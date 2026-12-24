# Third-party notices for the Quietbus window

Quietbus itself is MIT. These parts keep their own terms.

## Slint 1.19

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

## Barlow Semi Condensed

Copyright 2017 The Barlow Project Authors (https://github.com/jpt/barlow).
SIL Open Font License 1.1, in [ui/fonts/OFL.txt](ui/fonts/OFL.txt). The font
files are unmodified, from the
[Google Fonts repository](https://github.com/google/fonts/tree/main/ofl/barlowsemicondensed).

## Rust crates

Everything else comes from crates.io under permissive licences (MIT, Apache-2.0,
BSD, Zlib, ISC, BSL-1.0, Unicode-3.0, Unlicense). A release must ship their
licence texts too; `cargo about` can collect them.
