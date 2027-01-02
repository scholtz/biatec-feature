package io.github.scholtz.biatec.feature;

import com.dylibso.chicory.compiler.MachineFactoryCompiler;
import com.dylibso.chicory.runtime.ExportFunction;
import com.dylibso.chicory.runtime.Instance;
import com.dylibso.chicory.runtime.Machine;
import com.dylibso.chicory.wasm.Parser;
import com.dylibso.chicory.wasm.WasmModule;
import com.dylibso.chicory.wasm.types.MemoryLimits;
import java.io.IOException;
import java.io.InputStream;
import java.io.UncheckedIOException;
import java.nio.charset.StandardCharsets;
import java.util.function.Function;

/**
 * One instance of the engine of the edge as a WebAssembly module (docs/ENGINE-WASM.md). One thread
 * at a time. After a trap it must not be used again.
 */
final class WasmEngine {
    private static final int ABI_VERSION = 1;
    // 1 GiB, which inputs within the limits of the module stay below.
    private static final int MAX_PAGES = 16384;

    /** Translated to JVM code once for all instances, at the first use. */
    private static final class Module {
        static final WasmModule WASM = parse();
        static final Function<Instance, Machine> MACHINE = MachineFactoryCompiler.compile(WASM);

        private static WasmModule parse() {
            try (InputStream in = WasmEngine.class.getResourceAsStream("biatec_engine.wasm")) {
                if (in == null) {
                    throw new IllegalStateException("the engine is not in the jar");
                }
                return Parser.parse(in);
            } catch (IOException e) {
                throw new UncheckedIOException(e);
            }
        }
    }

    private final Instance instance;
    private final ExportFunction alloc;
    private final ExportFunction free;
    private final ExportFunction load;
    private final ExportFunction evaluate;

    /** Translates the module now, which takes a moment in a process, and is not a matter of the network. */
    static void prepare() {
        java.util.Objects.requireNonNull(Module.MACHINE);
    }

    WasmEngine() {
        this(MAX_PAGES);
    }

    WasmEngine(int maxPages) {
        int initial = Module.WASM.memorySection().orElseThrow().getMemory(0).limits().initialPages();
        instance = Instance.builder(Module.WASM)
                .withMachineFactory(Module.MACHINE)
                .withMemoryLimits(new MemoryLimits(initial, Math.max(initial, maxPages)))
                .build();
        long version = instance.export("biatec_abi_version").apply()[0];
        if (version != ABI_VERSION) {
            throw new IllegalStateException("the engine has the ABI version " + version);
        }
        alloc = instance.export("biatec_alloc");
        free = instance.export("biatec_free");
        load = instance.export("biatec_load");
        evaluate = instance.export("biatec_evaluate");
    }

    String load(String definition) {
        return call(load, definition);
    }

    String evaluate(String request) {
        return call(evaluate, request);
    }

    private String call(ExportFunction function, String text) {
        byte[] input = text.getBytes(StandardCharsets.UTF_8);
        int pointer = 0;
        if (input.length > 0) {
            pointer = (int) alloc.apply(input.length)[0];
            if (pointer == 0) {
                throw new TooLarge();
            }
            instance.memory().write(pointer, input);
        }
        long packed = function.apply(pointer, input.length)[0];
        if (input.length > 0) {
            free.apply(pointer, input.length);
        }
        byte[] answer = instance.memory().readBytes((int) (packed >>> 32), (int) packed);
        return new String(answer, StandardCharsets.UTF_8);
    }

    /** The module refused the memory for the input; the instance is as before. */
    static final class TooLarge extends RuntimeException {
        private static final long serialVersionUID = 1L;

        TooLarge() {
            super("the input is larger than the engine takes");
        }
    }
}
