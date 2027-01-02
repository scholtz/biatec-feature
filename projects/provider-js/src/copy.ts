import { createHash } from 'node:crypto';
import { chmod, mkdir, readFile, rename, rm, stat, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { Deletions } from './deletions.js';
import type { Snapshot } from './source.js';

// By the path of the file.
const deletions = new Deletions();

/** What is kept between two starts of the application. */
export interface CopyStore {
  /** The saved snapshot, or nothing if there is none or it cannot be used. Never throws. */
  read(): Promise<Saved | undefined>;
  /** Saves the snapshot. Rejects when it could not be saved. */
  write(snapshot: Snapshot): Promise<void>;
  /** Deletes the copy. Never throws. */
  clear(): Promise<void>;
  /** Releases what the store holds, such as a connection. The store may be used again. Never throws. */
  close?(): Promise<void>;
}

// The end of the year 9999, the latest time that the date types of all languages hold.
const LATEST = 253_402_300_799_999;

/** Whether the value can be the time when a copy was saved. Anything else is no copy. */
export const isSavedAt = (value: unknown): value is number => Number.isInteger(value) && (value as number) >= 0 && (value as number) <= LATEST;

export interface Saved extends Snapshot {
  /** Milliseconds since 1970 when the copy was saved. */
  savedAt: number;
}

interface FileContent extends Saved {
  version: 1;
  /** Tells where the flags came from, so that a copy of another edge or project is never used. */
  id: string;
}

/**
 * The last flags in a file. The name tells the edge and the project, the
 * content does not hold the key of the SDK, and only the owner can read it.
 * Anything that is not as expected counts as no copy.
 */
export class DiskCopy implements CopyStore {
  private readonly file: string;
  private readonly id: string;

  /**
   * @param directory where the copies are kept; created if it is missing
   * @param source tells which flags these are: the address of the edge, the project and the key. Only a hash of it is kept.
   */
  constructor(private readonly directory: string, source: string, private readonly now: () => number = Date.now) {
    this.id = createHash('sha256').update(source).digest('hex');
    this.file = join(directory, `${this.id.slice(0, 24)}.json`);
  }

  async read(): Promise<Saved | undefined> {
    try {
      // A copy that had to be deleted is not used: it is deleted now, if it is not gone yet.
      const wanted = deletions.of(this.file);
      if (wanted) {
        await rm(this.file, { force: true });
        deletions.done(this.file, wanted);
        return undefined;
      }
      const info = await stat(this.file);
      // A file that somebody else put there is not ours. Windows has no owners in this sense.
      if (!info.isFile() || (process.getuid && info.uid !== process.getuid())) return undefined;
      const content = JSON.parse(await readFile(this.file, 'utf8')) as Partial<FileContent>;
      if (content.version !== 1 || content.id !== this.id || typeof content.flags !== 'string' || !isSavedAt(content.savedAt)) return undefined;
      const context = content.context && typeof content.context === 'object' && !Array.isArray(content.context) ? content.context : undefined;
      return { flags: content.flags, context, savedAt: content.savedAt };
    } catch {
      return undefined;
    }
  }

  async write(snapshot: Snapshot): Promise<void> {
    // A deletion that is asked for while this is written still counts.
    const replaced = deletions.of(this.file);
    await mkdir(this.directory, { recursive: true, mode: 0o700 });
    const content: FileContent = { version: 1, id: this.id, flags: snapshot.flags, context: snapshot.context, savedAt: this.now() };
    // Written next to the file and renamed, so that nobody reads half of it.
    const temporary = `${this.file}.${process.pid}.${Math.random().toString(36).slice(2)}.tmp`;
    try {
      await writeFile(temporary, JSON.stringify(content), { mode: 0o600 });
      await chmod(temporary, 0o600);
      await rename(temporary, this.file);
      deletions.done(this.file, replaced);
    } catch (error) {
      await rm(temporary, { force: true });
      throw error;
    }
  }

  async clear(): Promise<void> {
    const wanted = deletions.want(this.file);
    await rm(this.file, { force: true }).then(() => deletions.done(this.file, wanted), () => undefined);
  }
}
