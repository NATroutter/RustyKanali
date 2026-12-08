# Third-party notices

RustyKanali includes or links the components below. Each one keeps its own license.

## Roboto

The Roboto Regular, Bold, Medium and Light fonts are built into the executable. The System info editor draws text with them, so the editor matches the fonts of the display firmware.

- Copyright 2011 Google Inc.
- License: Apache License 2.0. The full text is in [assets/fonts/LICENSE.txt](assets/fonts/LICENSE.txt).
- Source: <https://github.com/googlefonts/roboto>

## tiny-skia

Draws the System info shapes before they are encoded into the media.

- Copyright 2011 Google Inc., 2020 Yevhenii Reizner
- License: BSD 3-Clause
- Source: <https://github.com/linebender/tiny-skia>

## chrono

Formats the time and date of the System info clock.

- Copyright the chrono contributors
- License: MIT or Apache License 2.0, at your option
- Source: <https://github.com/chronotope/chrono>

## Other Rust crates

The other crates in `Cargo.lock` keep their licenses as published on <https://crates.io>.

## Not included

RustyKanali does not ship LibreHardwareMonitor or FFmpeg. On Windows, System info reads the sensors from a LibreHardwareMonitor that you install yourself, through its local web server. FFmpeg is installed by you or downloaded by the app from its publisher.
