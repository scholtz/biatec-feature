/**
 * The copies that have to be deleted, by name: none of them is used before it is gone. It is kept outside
 * the stores, because a provider that is started again, or another one of the process, has a store of its
 * own. A deletion is noted before it is tried, so that it also counts while it is under way.
 */
export class Deletions {
  private readonly pending = new Map<string, object>();

  /** Notes that the copy has to go. */
  want(name: string): object {
    const request = {};
    this.pending.set(name, request);
    return request;
  }

  /** The request that is open for this copy, if any. */
  of(name: string): object | undefined {
    return this.pending.get(name);
  }

  /** The copy of this request is gone or replaced. A request made since then stays. */
  done(name: string, request: object | undefined): void {
    if (request && this.pending.get(name) === request) this.pending.delete(name);
  }
}
