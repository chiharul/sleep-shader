# Sleep Shader

Plays a [Shadertoy](https://www.shadertoy.com) shader full screen as a stand-in for putting your Windows PC to sleep.

The default shader is ["Colder Amoebas"](https://www.shadertoy.com/view/tlSXRz) by [Mipmap](https://www.shadertoy.com/user/Mipmap),
licensed [CC BY-NC-SA 4.0](https://creativecommons.org/licenses/by-nc-sa/4.0/). See [NOTICE.md](NOTICE.md).

## Install

Download `SleepShader-Setup.exe` from the Releases page and run it. It needs no admin rights. The file is not signed, so Windows
may warn about it: choose **More info**, then **Run anyway**.

## What it does

- Plays the shader when you click a desktop icon, press a shortcut, or leave the PC alone for a while.
- Wakes when you move the mouse, click or press a key, not for calls, popups, volume keys or a bumped desk.
- Adds shaders from a Shadertoy link, with their buffers and textures, and keeps them in a catalogue.
- Takes pasted shader code: Image, Buffers A-D and Common.
- Can go into real sleep after a set time, and lock the PC when it wakes.

**The PC is not really asleep while the shader plays.** A sleeping PC has no power for the graphics card. The PC
keeps running and uses about as much power as the shader needs.

## Limits

- Shadertoy only shows most shaders' code to members, so it may ask you to sign in once.
- Adding from a link needs Microsoft Edge WebView2, which normally comes with Windows 10 and 11.
- Video, music, microphone, webcam and keyboard inputs are not supported; shaders see them as black or silent.

## Build

With [Rust](https://rustup.rs) and the Visual Studio C++ build tools:

```
cargo test
cargo build --release
```

The installer is the same file under another name: copy `target\release\SleepShader.exe` to `SleepShader-Setup.exe`.

## License

Copyright (c) 2026 [chiharul](https://github.com/chiharul). Licensed under
[Creative Commons Attribution-NonCommercial-ShareAlike 4.0 International](https://creativecommons.org/licenses/by-nc-sa/4.0/)
(CC BY-NC-SA 4.0). In short, you may use, change and share this if you:

- give credit,
- don't use it commercially, and
- share your version under the same license.

[LICENSE](LICENSE) has the full terms. The default shader is Mipmap's work, under the same license; see [NOTICE.md](NOTICE.md).
The Rust libraries this app uses keep their own licenses.
