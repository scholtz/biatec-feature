# Benchmarks

Speed of the evaluation compared with other OpenFeature engines. The results are on the website under *Documentation, Benchmarks*, from [benchmarks.json](../website/src/benchmarks.json).

The flags in `flags.json` and the scenarios U1 to U7 come from the [suite of the flagd project](https://github.com/open-feature/flagd-evaluator/blob/main/benchmarks/shared/SPEC.md) (Apache 2.0). We did not choose them. Every program checks the returned value before it measures.

| Engine | Command |
|---|---|
| Ours and flagd-evaluator, both in Rust | `cd engine && taskset -c 0-15 cargo run --release` |
| flagd-core, JavaScript | `cd node && npm install && taskset -c 0-15 node engine.mjs` |
| flagd/core, Go, which the flagd server uses | see below |
| Servers with OFREP | `(cd ../e2e && npm ci && npm run up) && node servers/run.mjs` |

```sh
git clone https://github.com/open-feature/flagd-evaluator && cd flagd-evaluator
git checkout d70f3fceda7a828a6048a3362830f614eb3724c2
cd benchmarks/go && taskset -c 0-15 go test -run '^$' -bench '^BenchmarkU[1-7]$/^flagd-core$' -benchtime 2s -count 5
```

For a fair result:

- Run one program at a time on a quiet computer, on cores of the same speed (`taskset`, `serverCores` in `servers/run.mjs`).
- Compare the best samples, because other programs only make a sample slower. Run everything at least twice, because a whole run can be twice as slow on a busy computer. Do not call an engine faster for a difference below 25 %. The published results are from the two runs of each program with the least disturbance.
- `servers/run.mjs` gives every server two cores, its default settings (only less logging for GO Feature Flag and Flipt), the same flag and the same request.
- Use the long samples of the Go suite. With samples of 0.2 s, flagd/core reached only half of its speed with several threads.

Versions of the published results: Rust 1.99, Go 1.26.12, Node.js 24, flagd/core 0.19.3, @openfeature/flagd-core 5.0.0, flagd-evaluator at the commit above, and the server images in `servers/run.mjs`. The programs ran in the containers `rust:1.99-slim-bookworm`, `golang:1.26-bookworm` and `node:24-alpine` (`--cpuset-cpus 0-15`), on Docker Desktop for Windows.
