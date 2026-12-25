# Parts by other projects

Biatec Feature has the [MIT licence](LICENSE). The libraries that it uses have licences of their own, listed in `Cargo.lock` and the `package-lock.json` files. This part needs an explanation:

**Falcon signatures.** The signatures of flag data use the crate [`algo-falcon`](https://github.com/xarmian/algod-rust/tree/b002fae4744f6f082396e698795fe53eb3131e3f/crates/core/algo-falcon) of algod-rust. That repository has the licence AGPL-3.0-or-later, and the files of the crate say so. Ludovit Scholtz, its author and a maintainer of algod-rust, allows the use of the Falcon implementation in this crate under the MIT licence (25 December 2026). The permission is for this crate only. Nothing else of algod-rust is used here.

The Rust code of the crate is a port of the C code of the [reference implementation of Falcon](https://falcon-sign.info) in the [deterministic variant of Algorand](https://github.com/algorand/falcon), which has this licence:

```
Original Falcon implementation: Copyright (c) 2017-2019 Falcon Project
Deterministic mode extensions: Copyright (c) Algorand, Inc.

MIT License:

Permission is hereby granted, free of charge, to any person obtaining
a copy of this software and associated documentation files (the
"Software"), to deal in the Software without restriction, including
without limitation the rights to use, copy, modify, merge, publish,
distribute, sublicense, and/or sell copies of the Software, and to
permit persons to whom the Software is furnished to do so, subject to
the following conditions:

The above copyright notice and this permission notice shall be
included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.
IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT,
TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE
SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
```
