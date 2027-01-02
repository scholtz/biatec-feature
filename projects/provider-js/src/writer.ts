import type { CopyStore } from './copy.js';
import type { Snapshot } from './source.js';

/**
 * Writes and deletes the copy one after the other, so that an older snapshot does not replace a newer
 * one. What arrives while a write is under way replaces what was waiting: there is never more than one
 * operation under way and one waiting, however many flags arrive while the store is slow.
 */
export class CopyWriter {
  private clearing = false;
  private next?: Snapshot;
  private scheduled = false;
  private chain: Promise<void>;

  /** @param after what has to be done first, such as the writes of the run before */
  constructor(private readonly store: CopyStore, private readonly failed: (error: Error) => void, after: Promise<void> = Promise.resolve()) {
    this.chain = after;
  }

  write(snapshot: Snapshot): void {
    this.next = snapshot;
    this.schedule();
  }

  /** Deletes the copy, after a write that is under way, so that it does not bring the copy back. */
  clear(): void {
    this.clearing = true;
    this.next = undefined;
    this.schedule();
  }

  /** When everything asked for so far is done. Never rejects. */
  idle(): Promise<void> {
    return this.chain;
  }

  private schedule(): void {
    if (this.scheduled) return;
    this.scheduled = true;
    this.chain = this.chain.then(() => this.run());
  }

  private async run(): Promise<void> {
    const { clearing, next } = this;
    this.scheduled = false;
    this.clearing = false;
    this.next = undefined;
    try {
      if (clearing) await this.store.clear();
      if (next) await this.store.write(next);
    } catch (error) {
      this.failed(error as Error);
    }
  }
}
