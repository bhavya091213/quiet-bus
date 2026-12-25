# Third-party code and models

Quietbus itself is MIT. The parts below keep their own terms. The macOS driver is
a separate file with its own notices, which are built into it:
[drivers/macos/THIRD_PARTY.md](drivers/macos/THIRD_PARTY.md).

Quietbus.app carries this file in `Contents/Resources`, with the font's licence
as `OFL.txt` and the licences of all Rust code as `RUST-CRATES.txt` and
`RUST-STANDARD-LIBRARY.html`.

## DeepFilterNet3 (weights and ported code)

- Source: <https://github.com/Rikorose/DeepFilterNet>, commit
  `7b14b895fe7fc42cab72b4a4c1e49c982bd6404b`
- Used under the MIT licence (offered as MIT or Apache-2.0).
- `crates/quietbus-neural/src/deepfilter/` is ported from `libDF/src/lib.rs` and
  `libDF/src/tract.rs`.
- `crates/quietbus-neural/models/deepfilternet3/` holds the unmodified files from
  [`models/DeepFilterNet3_onnx.tar.gz`](https://github.com/Rikorose/DeepFilterNet/raw/7b14b895fe7fc42cab72b4a4c1e49c982bd6404b/models/DeepFilterNet3_onnx.tar.gz).

| File | SHA-256 |
|---|---|
| `DeepFilterNet3_onnx.tar.gz` | `c94d91f70911001c946e0fabb4aa9adc37045f45a03b56008cb0c8244cb63616` |
| `enc.onnx` | `7c5399d3da8a50ebef1c1a0ae421b33376aa5e45d0e92df16da7e83c9c131916` |
| `erb_dec.onnx` | `ab669a1d10afe20911728b33053a452071042317a90581092b325da7b2f9d895` |
| `df_dec.onnx` | `23114ce3b0f6464b763ee62f7bb8aab6b2a129a21eabd5bcfe59413db05f278a` |

```text
The MIT License (MIT)
Copyright (c) 2021 Hendrik Schröter

Permission is hereby granted, free of charge, to any person obtaining a copy of
this software and associated documentation files (the "Software"), to deal in
the Software without restriction, including without limitation the rights to
use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software is furnished to do so,
subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS
FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR
COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER
IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN
CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
```

## DPDFNet-2 at 48 kHz (weights)

- Source: <https://github.com/ceva-ip/DPDFNet>, commit
  `9bd9844a227bb6aa57e55588d8d0e961fcff1c46`, which links to the official model
  page <https://huggingface.co/Ceva-IP/DPDFNet>, revision
  `dd6818d00f50c836fed43a6243ebe49116de5964`.
- Licence: Apache-2.0 for the code and, on the model page, for the weights. A copy
  is in `crates/quietbus-neural/models/dpdfnet/LICENSE`; binary releases must
  include it. The project has no NOTICE file.
- `crates/quietbus-neural/models/dpdfnet/` holds the unmodified file. Its code is
  not used: `src/dpdfnet.rs` only runs the network. `tests/data/dpdfnet2_official.f32`
  is output of the official code for a synthetic signal.

| File | SHA-256 |
|---|---|
| [`dpdfnet2_48khz_hr.onnx`](https://huggingface.co/Ceva-IP/DPDFNet/resolve/dd6818d00f50c836fed43a6243ebe49116de5964/onnx/dpdfnet2_48khz_hr.onnx) | `7f0575a5cec0ba4ffd8f8bd657e06d007e4ccdd955d76faab922b9d3291dc14b` |

## RNNoise (weights and code, through a dependency)

- Source: the [nnnoiseless](https://crates.io/crates/nnnoiseless) crate 0.5.2, a Rust
  port of <https://github.com/xiph/rnnoise>. Its weights are built into the crate.
- `crates/quietbus-rnnoise` and `crates/quietbus-hip` hold ported code, and the
  first also the weights. Their notices are in `LICENSE-RNNOISE` and
  `NOTICE-RNNOISE` there.
- Licence: BSD-3-Clause. Binary releases must include this notice.

```text
Copyright (c) 2020, Joe Neeman
Copyright (c) 2017, Mozilla
Copyright (c) 2007-2017, Jean-Marc Valin
Copyright (c) 2005-2017, Xiph.Org Foundation
Copyright (c) 2003-2004, Mark Borgerding

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions
are met:

- Redistributions of source code must retain the above copyright
notice, this list of conditions and the following disclaimer.

- Redistributions in binary form must reproduce the above copyright
notice, this list of conditions and the following disclaimer in the
documentation and/or other materials provided with the distribution.

- Neither the name of the Xiph.Org Foundation nor the names of its
contributors may be used to endorse or promote products derived from
this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
``AS IS'' AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED.  IN NO EVENT SHALL THE FOUNDATION
OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

## Slint 1.19 (the window)

Copyright SixtyFPS GmbH. Slint is offered under GPL-3.0, a royalty-free licence
or a paid one. Quietbus uses the
[Slint Royalty-free Desktop, Mobile, and Web Applications License 2.0](https://github.com/slint-ui/slint/blob/master/LICENSES/LicenseRef-Slint-Royalty-free-2.0.md).

It asks for one of these in return:

- the `AboutSlint` widget on an About screen reachable from the top-level menu.
  Quietbus shows it from the tray menu ("About Quietbus") and the About button.
- or the Slint badge on the public page where the program is downloaded.

It does not allow use in embedded systems, or an application that exposes
Slint's own API. A fork must keep the attribution or choose another Slint
licence.

## Barlow Semi Condensed (the window's font)

Copyright 2017 The Barlow Project Authors (https://github.com/jpt/barlow).
SIL Open Font License 1.1, in
[crates/quietbus-ui/ui/fonts/OFL.txt](crates/quietbus-ui/ui/fonts/OFL.txt). The
font files are unmodified, from the
[Google Fonts repository](https://github.com/google/fonts/tree/main/ofl/barlowsemicondensed).

## Rust crates

Everything else comes from crates.io under permissive licences (MIT, Apache-2.0,
BSD, Zlib, ISC, BSL-1.0, Unicode-3.0, Unlicense). A release must ship their
licence texts too. `packaging/macos/crate-licences.py` collects them for the Mac
app.
