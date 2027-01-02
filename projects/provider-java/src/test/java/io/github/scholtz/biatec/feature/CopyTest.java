package io.github.scholtz.biatec.feature;

import static io.github.scholtz.biatec.feature.Fakes.FLAGS;
import static io.github.scholtz.biatec.feature.Fakes.pause;
import static io.github.scholtz.biatec.feature.Fakes.until;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import dev.openfeature.sdk.OpenFeatureAPI;
import java.io.IOException;
import java.net.ServerSocket;
import java.nio.charset.StandardCharsets;
import java.nio.file.FileSystems;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.attribute.PosixFilePermissions;
import java.time.Duration;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.CompletableFuture;
import org.junit.jupiter.api.Assumptions;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;
import redis.clients.jedis.Jedis;

class CopyTest {
    private static final String ADDRESS = "edge.example.com:8013";
    private static final long SAVED_AT = 1_798_900_000_000L;

    @TempDir
    Path directory;

    private final Fakes.MutableClock clock = new Fakes.MutableClock();

    /** Redis in memory, with faults. */
    private static final class Memory implements RedisCommands {
        final Map<String, String> values = new ConcurrentHashMap<>();
        final Map<String, Long> expiry = new ConcurrentHashMap<>();
        volatile Exception fail;
        volatile long delay;

        private void check() throws Exception {
            pause(delay);
            if (fail != null) {
                throw fail;
            }
        }

        @Override
        public String get(String key) throws Exception {
            check();
            return values.get(key);
        }

        @Override
        public void set(String key, String value, long expireMillis) throws Exception {
            check();
            values.put(key, value);
            expiry.put(key, expireMillis);
        }

        @Override
        public void del(String key) throws Exception {
            check();
            values.remove(key);
        }
    }

    private RedisCopy redis(RedisOptions options, String id, String key, Duration maxAge) {
        return new RedisCopy(options, id, key, maxAge, clock);
    }

    /** The golden vectors of docs/PROVIDERS.md. */
    @Test
    void theGoldenVectorsOfTheSavedCopy() throws Exception {
        String first = CopyFormat.id(ADDRESS, "shop", "server-key\n", null);
        assertEquals("37e3e56647df574cfffc0c37a0ea7f7c9cfdcf3b81ae0d65328c929591337ec7", first);
        String other = "\t server-<&>-key\u00a0\n";
        String second = CopyFormat.id(ADDRESS, "shop", other, "ž obchod <&>");
        assertEquals("f4598100075c62b2e75f1c00d17dc46ffa32c901b3cc505eb2ae6d740a76b5fd", second.substring(0, 64));
        Memory memory = new Memory();
        RedisOptions options = RedisOptions.client(memory);
        redis(options, first, "server-key", null).write(new Snapshot("{\"flags\":{}}", Map.of("region", "eu")));
        String value = memory.values.get("biatec:feature:copy:" + first);
        assertEquals("{\"id\":\"" + first + "\",\"flags\":\"{\\\"flags\\\":{}}\",\"context\":{\"region\":\"eu\"},\"savedAt\":1798900000000}",
                Json.read(value).get("body").textValue());
        assertEquals("pixbWFzFzThokjynGDq82lhuNis/Ju7V4PgPzjRdxyQ=", Json.read(value).get("mac").textValue());
        redis(options, second, Texts.trim(other), null).write(new Snapshot(
                "{\"flags\":{},\"metadata\":{\"owner\":\"Žofia <&> /\"}}", Map.of("city", "Košice")));
        assertEquals("aIyvz9kWEYf5RNOjbKWMpvy0Vtt3tPM5WbCnuYk3eII=",
                Json.read(memory.values.get("biatec:feature:copy:" + second)).get("mac").textValue());
        DirectoryCopy file = new DirectoryCopy(directory, second, clock);
        file.write(new Snapshot("{\"flags\":{}}", null));
        assertTrue(Files.exists(directory.resolve("f4598100075c62b2e75f1c00.json")));
    }

    @Test
    void trimAndCompactJsonAreThoseOfJavaScript() {
        assertEquals("\u0085a\u0085", Texts.trim("\ufeff\u3000\u205f\u202f\u2029\u2028\u200a\u2000\u1680\u000b\u0085a\u0085\r "));
        assertEquals("", Texts.trim(" \t "));
        assertEquals("\"\\\"\\\\\\b\\t\\n\\f\\r\\u0001\\u001f/<>&\u2028\u2029\ud83d\ude00\\ud800x\\udc00\\ud800\"",
                Json.write("\"\\\b\t\n\f\r\u0001\u001f/<>&\u2028\u2029\ud83d\ude00\ud800x\udc00\ud800"));
        assertEquals("[1,3,2.5,null,null,true,null,100000000000000000000]",
                Json.write(java.util.Arrays.asList(1L, 3.0, 2.5, Double.NaN, Double.NEGATIVE_INFINITY, true, null, 1e20)));
        assertThrows(IllegalArgumentException.class, () -> Json.write(new Object()));
        // Half a pair becomes an escape of U+FFFD; an escaped backslash before "ud800" is only text.
        String replaced = Json.writeWellFormed("a\ud800b\\ud800\\\udc00\ud83d\ude00");
        assertEquals("\"a\\ufffdb\\\\ud800\\\\\\ufffd\ud83d\ude00\"", replaced);
        assertFalse(Texts.writable("a\0"));
        assertFalse(Texts.writable("\ud800"));
        assertTrue(Texts.writable("\ud83d\ude00"));
        assertEquals(44, Texts.hmac("", "x").length());
    }

    @Test
    void whatIsWrittenIsReadAgainInADirectoryThatIsCreated() throws Exception {
        Path nested = directory.resolve("a/b");
        String id = CopyFormat.id(ADDRESS, null, "secret", null);
        DirectoryCopy copy = new DirectoryCopy(nested, id, clock);
        assertNull(copy.read());
        Snapshot snapshot = new Snapshot(FLAGS, Map.of("region", "eu"));
        copy.write(snapshot);
        assertEquals(snapshot, copy.read().snapshot());
        assertEquals(SAVED_AT, copy.read().savedAt());
        Path file = nested.resolve(id.substring(0, 24) + ".json");
        String text = new String(Files.readAllBytes(file), StandardCharsets.UTF_8);
        assertFalse(text.contains("secret"));
        if (FileSystems.getDefault().supportedFileAttributeViews().contains("posix")) {
            assertEquals("rw-------", PosixFilePermissions.toString(Files.getPosixFilePermissions(file)));
            assertEquals("rwx------", PosixFilePermissions.toString(Files.getPosixFilePermissions(nested)));
        }
        try (var files = Files.list(nested)) {
            assertEquals(1, files.count());
        }
        // A copy of another source is not read.
        assertNull(new DirectoryCopy(nested, id.substring(0, 24) + "0".repeat(40), clock).read());
        copy.clear();
        copy.clear();
        assertNull(copy.read());
    }

    @Test
    void aFileThatIsNotACopyIsNoCopy() throws Exception {
        String id = "a".repeat(64);
        DirectoryCopy copy = new DirectoryCopy(directory, id, clock);
        Path file = directory.resolve("a".repeat(24) + ".json");
        for (String content : new String[] {"", "nope", "[]", "{\"version\":2}", "{\"version\":1,\"id\":\"x\"}",
                "{\"version\":1,\"id\":\"" + id + "\",\"flags\":1,\"savedAt\":1}",
                "{\"version\":1,\"id\":\"" + id + "\",\"flags\":\"{}\",\"savedAt\":\"1\"}"}) {
            Files.write(file, content.getBytes(StandardCharsets.UTF_8));
            assertNull(copy.read(), content);
        }
        Files.write(file, ("{\"version\":1,\"id\":\"" + id + "\",\"flags\":\"{}\",\"context\":[],\"savedAt\":5}")
                .getBytes(StandardCharsets.UTF_8));
        assertNull(copy.read().snapshot().context());
        Files.delete(file);
        Files.createDirectory(file);
        assertNull(copy.read());
        // A file in place of the directory.
        Path blocked = Files.createFile(directory.resolve("blocked"));
        DirectoryCopy into = new DirectoryCopy(blocked, id, clock);
        assertThrows(IOException.class, () -> into.write(new Snapshot("{}", null)));
        assertNull(into.read());
        assertTrue(DirectoryCopy.ownedBy(1000, 1000));
        assertFalse(DirectoryCopy.ownedBy(0, 1000));
    }

    @Test
    void theDirectoryRemembersADeletionThatFailed() throws Exception {
        String id = "b".repeat(64);
        Path file = directory.resolve("b".repeat(24) + ".json");
        // A directory that is not empty cannot be deleted, on any system.
        Files.createDirectory(file);
        Path inside = Files.createFile(file.resolve("x"));
        DirectoryCopy copy = new DirectoryCopy(directory, id, clock);
        copy.clear();
        assertNull(copy.read());
        Files.delete(inside);
        Files.delete(file);
        Files.write(file, ("{\"version\":1,\"id\":\"" + id + "\",\"flags\":\"{}\",\"savedAt\":5}").getBytes(StandardCharsets.UTF_8));
        // Another store of the same copy deletes it before it reads.
        assertNull(new DirectoryCopy(directory, id, clock).read());
        assertFalse(Files.exists(file));
    }

    @Test
    void redisKeepsTheFlagsSignedWithoutTheKey() throws Exception {
        Memory memory = new Memory();
        RedisOptions options = RedisOptions.client(memory).withPrefix("p:");
        RedisCopy copy = redis(options, "id1", "secret", Duration.ofMinutes(1));
        assertNull(copy.read());
        Snapshot snapshot = new Snapshot(FLAGS, Map.of("region", "eu"));
        copy.write(snapshot);
        assertEquals(60_000L, memory.expiry.get("p:id1"));
        assertFalse(memory.values.get("p:id1").contains("secret"));
        assertEquals(snapshot, copy.read().snapshot());
        assertNull(redis(options, "id1", "other", null).read());
        redis(options, "id2", "secret", Duration.ZERO).write(snapshot);
        assertEquals(0L, memory.expiry.get("p:id2"));
        String good = memory.values.get("p:id1");
        for (String value : new String[] {"nope", "{}", "{\"version\":1,\"body\":1,\"mac\":\"x\"}",
                "{\"version\":1,\"body\":\"{}\",\"mac\":1}", good.replace("eu", "us")}) {
            memory.values.put("p:id1", value);
            assertNull(copy.read(), value);
        }
        // Signed, but of other flags.
        String body = "{\"id\":\"other\",\"flags\":\"{}\",\"savedAt\":1}";
        memory.values.put("p:id1", Json.write(Map.of("version", 1, "body", body, "mac", Texts.hmac("secret", body))));
        assertNull(copy.read());
        copy.clear();
        assertFalse(memory.values.containsKey("p:id1"));
        copy.close();
    }

    @Test
    void aRedisThatFailsOrDoesNotAnswerNeverReachesTheApplication() throws Exception {
        Memory memory = new Memory();
        RedisCopy copy = redis(RedisOptions.client(memory).withTimeout(Duration.ofMillis(50)), "slow", "k", null);
        copy.write(new Snapshot("{}", null));
        memory.fail = new IOException("away");
        assertNull(copy.read());
        copy.clear();
        assertThrows(Exception.class, () -> copy.write(new Snapshot("{}", null)));
        memory.fail = null;
        // A deletion that failed is done before the next read, also by another store.
        assertNull(redis(RedisOptions.client(memory), "slow", "k", null).read());
        assertTrue(memory.values.isEmpty());
        memory.delay = 500;
        long begun = System.nanoTime();
        assertNull(copy.read());
        assertTrue(System.nanoTime() - begun < 400_000_000L);
    }

    @Test
    void aRedisThatCannotBeReached() throws Exception {
        int port;
        try (ServerSocket socket = new ServerSocket(0)) {
            port = socket.getLocalPort();
        }
        RedisCopy copy = redis(
                RedisOptions.url("redis://127.0.0.1:" + port).withTimeout(Duration.ofMillis(200)), "x", "k", null);
        assertNull(copy.read());
        assertThrows(Exception.class, () -> copy.write(new Snapshot("{}", null)));
        copy.clear();
        copy.close();
        copy.close();
    }

    private static String realRedis() {
        String url = System.getenv("REDIS_URL");
        Assumptions.assumeTrue(url != null, "REDIS_URL is not set");
        return url;
    }

    @Test
    void withARealRedis() throws Exception {
        String url = realRedis();
        String id = CopyFormat.id(ADDRESS, "real", "k" + System.nanoTime(), null);
        RedisCopy copy = redis(RedisOptions.url(url), id, "k", Duration.ofSeconds(30));
        Snapshot snapshot = new Snapshot(FLAGS, Map.of("region", "eu"));
        try (Jedis jedis = new Jedis(java.net.URI.create(url))) {
            copy.write(snapshot);
            long left = jedis.pttl("biatec:feature:copy:" + id);
            assertTrue(left > 0 && left <= 30_000, String.valueOf(left));
            assertEquals(snapshot, copy.read().snapshot());
            // A connection that is lost is found again.
            jedis.sendCommand(redis.clients.jedis.Protocol.Command.CLIENT, "KILL", "TYPE", "normal", "SKIPME", "yes");
            copy.read();
            assertNotNull(copy.read());
            copy.close();
            assertNotNull(copy.read());
            copy.clear();
            assertFalse(jedis.exists("biatec:feature:copy:" + id));
        } finally {
            copy.close();
        }
    }

    @Test
    void withARealRedisAProviderStartsFromWhatAnotherOneSaved() {
        String url = realRedis();
        String key = "key-" + System.nanoTime();
        BiatecFeatureOptions options = BiatecFeatureOptions.builder("edge:8013", key)
                .connectTimeout(Duration.ofMillis(200))
                .copy(CopyOptions.redis(RedisOptions.url(url)))
                .build();
        Fakes.Source source = new Fakes.Source();
        BiatecFeatureProvider first = new BiatecFeatureProvider(options, new BiatecFeatureProvider.Parts().source(source));
        OpenFeatureAPI api = OpenFeatureAPI.createIsolated();
        CompletableFuture<Void> started = CompletableFuture.runAsync(() -> api.setProviderAndWait(first));
        source.snapshot(FLAGS);
        started.join();
        // The shutdown waits for the write.
        api.shutdown();
        try (Fakes.App app = new Fakes.App(new BiatecFeatureProvider(options,
                new BiatecFeatureProvider.Parts().source(new Fakes.Source())))) {
            app.start().join();
            assertEquals("hello", app.client.getStringValue("text", "code"));
        }
    }

    @Test
    void theCopyInRedisOfAProviderWithoutARedis() {
        BiatecFeatureOptions options = BiatecFeatureOptions.builder("edge:8013", "k")
                .connectTimeout(Duration.ofMillis(100))
                .copy(CopyOptions.redis(RedisOptions.url("redis://127.0.0.1:1").withTimeout(Duration.ofMillis(100))))
                .build();
        Fakes.Source source = new Fakes.Source();
        try (Fakes.App app = new Fakes.App(new BiatecFeatureProvider(options,
                new BiatecFeatureProvider.Parts().source(source)))) {
            CompletableFuture<Void> started = app.start();
            source.snapshot(FLAGS);
            started.join();
            until(() -> app.client.getStringValue("text", "code").equals("hello"));
        }
    }

    @Test
    void aSavedAtThatIsNoTimeIsNoCopy() throws Exception {
        for (String savedAt : new String[] {"1e400", "1e19", "99999999999999999999", "-1", "\"1\"", "null"}) {
            assertNull(CopyFormat.saved(Json.read("{\"id\":\"i\",\"flags\":\"{}\",\"savedAt\":" + savedAt + "}"), "i"), savedAt);
        }
    }
}
