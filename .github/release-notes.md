## Running btm-lobby

btm-lobby sets up internet matches and then starts `btm-playtest`, which it downloads from the btm releases for each room. You need your own copy of Total Annihilation 3.1c: no game data is included.

### Linux

64-bit x86 with glibc 2.39 or newer (Ubuntu 24.04, Debian 13, Fedora 40 or later), on X11 or Wayland, with a Vulkan or OpenGL driver.

```sh
tar -xzf @NAME@-linux-x86_64.tar.gz
cd @NAME@-linux-x86_64
./btm-lobby
```

"Install btm-lobby" on its first page then adds it to your applications menu; an installed btm-lobby can update itself.

### Windows

64-bit x86, Windows 10 or later. Unpack `@NAME@-windows-x86_64.zip` and run `btm-lobby.exe` in the unpacked folder. "Install btm-lobby" on its first page then adds it to your Start menu; an installed btm-lobby can update itself.

The program is not signed: if SmartScreen stops it, choose "More info", then "Run anyway".

### macOS

macOS 11 or later, on Apple silicon or Intel. The program is not notarised, so macOS blocks a downloaded copy until the `xattr` line below clears it:

```sh
tar -xzf @NAME@-macos-universal.tar.gz
cd @NAME@-macos-universal
xattr -d com.apple.quarantine btm-lobby 2>/dev/null
./btm-lobby
```
