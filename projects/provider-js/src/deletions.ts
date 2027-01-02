/**
 * The copies that have to be deleted, by name: none of them is used before it is gone. It is kept outside
 * the stores, because a provider that is started again, or another one of the process, has a store of its
 * own. A deletion is noted before it is tried, so that it also counts while it is under way.
 */
export class Deletions {
  private readonly pending = new Map<string, object>();
  private readonly asked = new Map<string, number>();
  private readonly held = new Map<string, number>();

  /** Notes that the copy has to go. */
  want(name: string): object {
    const request = {};
    this.pending.set(name, request);
    this.asked.set(name, this.times(name) + 1);
    return request;
  }

  /** The request that is open for this copy, if any. */
  of(name: string): object | undefined {
    return this.pending.get(name);
  }

  /** How often this copy had to be deleted. */
  times(name: string): number {
    return this.asked.get(name) ?? 0;
  }

  /**
   * A write that was given up may still arrive: until the returned function is called, no deletion of
   * this copy counts as done.
   */
  hold(name: string): () => void {
    this.held.set(name, (this.held.get(name) ?? 0) + 1);
    return () => { this.held.set(name, this.held.get(name)! - 1); };
  }

  /** The copy of this request is gone or replaced. A request made since then stays. */
  done(name: string, request: object | undefined): void {
    if (request && !this.held.get(name) && this.pending.get(name) === request) this.pending.delete(name);
  }
}
