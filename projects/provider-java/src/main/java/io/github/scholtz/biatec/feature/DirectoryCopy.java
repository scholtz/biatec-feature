package io.github.scholtz.biatec.feature;

import com.fasterxml.jackson.databind.JsonNode;
import com.sun.security.auth.module.UnixSystem;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.AtomicMoveNotSupportedException;
import java.nio.file.FileSystems;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.nio.file.attribute.FileAttribute;
import java.nio.file.attribute.PosixFilePermissions;
import java.time.Clock;
import java.util.Map;
import java.util.UUID;

/**
 * The last flags in a file. The name tells the edge, the project and the key, the content does not
 * hold the key, and only the owner can read it. Anything that is not as expected counts as no copy.
 */
final class DirectoryCopy implements CopyStore {
    // By the path of the file.
    private static final Deletions DELETIONS = new Deletions();

    private final Path directory;
    private final Path file;
    private final String id;
    private final Clock clock;
    private final boolean posix;

    DirectoryCopy(Path directory, String id, Clock clock) {
        this.directory = directory.toAbsolutePath();
        this.id = id;
        this.file = this.directory.resolve(id.substring(0, 24) + ".json");
        this.clock = clock;
        this.posix = FileSystems.getDefault().supportedFileAttributeViews().contains("posix");
    }

    @Override
    public Saved read() {
        try {
            // A copy that had to be deleted is not used: it is deleted now, if it is not gone yet.
            Object wanted = DELETIONS.of(file.toString());
            if (wanted != null) {
                Files.deleteIfExists(file);
                DELETIONS.done(file.toString(), wanted);
                return null;
            }
            if (!Files.isRegularFile(file) || !isOwn()) {
                return null;
            }
            JsonNode content = Json.read(new String(Files.readAllBytes(file), StandardCharsets.UTF_8));
            return CopyFormat.version(content) ? CopyFormat.saved(content, id) : null;
        } catch (IOException | RuntimeException e) {
            return null;
        }
    }

    /** A file that somebody else put there is not ours. Systems without owners in this sense pass. */
    private boolean isOwn() throws IOException {
        if (!FileSystems.getDefault().supportedFileAttributeViews().contains("unix")) {
            return true;
        }
        return ownedBy(((Number) Files.getAttribute(file, "unix:uid")).longValue(), new UnixSystem().getUid());
    }

    static boolean ownedBy(long owner, long user) {
        return (int) owner == (int) user;
    }

    private FileAttribute<?>[] mode(String mode) {
        return posix
                ? new FileAttribute<?>[] {PosixFilePermissions.asFileAttribute(PosixFilePermissions.fromString(mode))}
                : new FileAttribute<?>[0];
    }

    @Override
    public void write(Snapshot snapshot) throws IOException {
        // A deletion that is asked for while this is written still counts.
        Object replaced = DELETIONS.of(file.toString());
        Files.createDirectories(directory, mode("rwx------"));
        Map<String, Object> content = CopyFormat.members("version", 1);
        content.put("id", id);
        CopyFormat.content(content, snapshot, clock.millis());
        // Written next to the file and renamed, so that nobody reads half of it.
        Path temporary = file.resolveSibling(file.getFileName() + "." + UUID.randomUUID() + ".tmp");
        try {
            Files.createFile(temporary, mode("rw-------"));
            if (posix) {
                Files.setPosixFilePermissions(temporary, PosixFilePermissions.fromString("rw-------"));
            }
            Files.write(temporary, Json.write(content).getBytes(StandardCharsets.UTF_8));
            move(temporary, file);
            DELETIONS.done(file.toString(), replaced);
        } finally {
            Files.deleteIfExists(temporary);
        }
    }

    private static void move(Path from, Path to) throws IOException {
        try {
            Files.move(from, to, StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING);
        } catch (AtomicMoveNotSupportedException e) {
            Files.move(from, to, StandardCopyOption.REPLACE_EXISTING);
        }
    }

    @Override
    public void clear() {
        Object wanted = DELETIONS.want(file.toString());
        try {
            Files.deleteIfExists(file);
            DELETIONS.done(file.toString(), wanted);
        } catch (IOException e) {
            // Noted: it is not used, and deleted before it is read.
        }
    }
}
