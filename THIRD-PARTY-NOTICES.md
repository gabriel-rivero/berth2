# Third-party notices

Berth itself is MIT (see `LICENSE`). This file lists every dependency that ships in a
release and the license it is used under, so a binary can be redistributed lawfully:
Apache-2.0 section 4 requires the license text and the notices to travel with the
binary, and the dual-licensed crates are used under the permissive option only.

- Packages in `core/Cargo.lock`: **572**, own crates excluded — 557 registry crates plus 15 git dependencies.
- License families in use: **17**
- Full texts: [`LICENSES/`](LICENSES/)
- Regenerate with `make notices` (`scripts/notices.py`)

## Bundled components

| Component | License | Where |
| --- | --- | --- |
| Ghostty (pinned engine) | MIT | `vendor/ghostty`, built into `GhosttyKit` |
| GhosttyKit framework | MIT | embedded in `Berth.app/Frameworks` |
| Lucide icons | ISC | `LICENSES/lucide.txt` |
| Rust dependencies | see below | statically linked into `berth`, `berth-gui`, `berth-ffi` |

## Copyleft dependencies

These declare a copyleft option. All of them are dual-licensed, so Berth uses
the permissive option; the copyleft terms do not apply to the distributed
binary. Verify this list when a dependency changes.

| Package | License expression |
| --- | --- |
| `r-efi` 5.3.0 | MIT OR Apache-2.0 OR LGPL-2.1-or-later |
| `r-efi` 6.0.0 | MIT OR Apache-2.0 OR LGPL-2.1-or-later |
| `self_cell` 1.3.0 | Apache-2.0 OR GPL-2.0-only |

## Git dependencies

Not published on crates.io, so their terms are read from the upstream repo at
the pinned commit.

| Package | Version | Repository |
| --- | --- | --- |
| `filedescriptor` | 0.8.3 | https://github.com/wezterm/wezterm?rev=2658f629 |
| `finl_unicode` | 1.3.0 | https://github.com/wez/finl_unicode.git?branch=no_std |
| `termwiz` | 0.24.0 | https://github.com/wezterm/wezterm?rev=2658f629 |
| `vtparse` | 0.7.0 | https://github.com/wezterm/wezterm?rev=2658f629 |
| `wezterm-bidi` | 0.2.3 | https://github.com/wezterm/wezterm?rev=2658f629 |
| `wezterm-blob-leases` | 0.1.1 | https://github.com/wezterm/wezterm?rev=2658f629 |
| `wezterm-cell` | 0.1.0 | https://github.com/wezterm/wezterm?rev=2658f629 |
| `wezterm-char-props` | 0.1.3 | https://github.com/wezterm/wezterm?rev=2658f629 |
| `wezterm-color-types` | 0.3.0 | https://github.com/wezterm/wezterm?rev=2658f629 |
| `wezterm-dynamic` | 0.2.1 | https://github.com/wezterm/wezterm?rev=2658f629 |
| `wezterm-dynamic-derive` | 0.1.1 | https://github.com/wezterm/wezterm?rev=2658f629 |
| `wezterm-escape-parser` | 0.1.0 | https://github.com/wezterm/wezterm?rev=2658f629 |
| `wezterm-input-types` | 0.1.0 | https://github.com/wezterm/wezterm?rev=2658f629 |
| `wezterm-surface` | 0.1.0 | https://github.com/wezterm/wezterm?rev=2658f629 |
| `wezterm-term` | 0.1.0 | https://github.com/wezterm/wezterm?rev=2658f629 |

## Dependencies by license

### MIT OR Apache-2.0 (240)

`accesskit 0.25.2`, `accesskit_atspi_common 0.21.2`, `accesskit_consumer 0.39.3`, `accesskit_ios 0.3.0`, `accesskit_macos 0.27.3`, `accesskit_unix 0.24.2`, `accesskit_windows 0.35.3`, `ahash 0.8.12`, `aligned 0.4.3`, `allocator-api2 0.2.22`, `android-activity 0.6.1`, `anstyle 1.0.14`, `anyhow 1.0.104`, `arbitrary 1.5.0`, `arboard 3.7.0`, `arrayvec 0.7.8`, `as-raw-xcb-connection 1.0.1`, `as-slice 0.2.1`, `askama 0.16.1`, `askama_derive 0.16.1`, `askama_macros 0.16.1`, `askama_parser 0.16.1`, `async-broadcast 0.7.2`, `async-recursion 1.2.0`, `async-trait 0.1.92`, `base64 0.22.1`, `basic-toml 0.1.10`, `bit_field 0.10.4`, `bitflags 2.13.2`, `block-buffer 0.10.4`, `bumpalo 3.20.4`, `camino 1.2.6`, `cargo-platform 0.3.0`, `cc 1.11.2`, `cfg-if 1.0.5`, `clap 4.6.7`, `clap_builder 4.6.7`, `clap_derive 4.6.7`, `clap_lex 1.1.1`, `core-foundation 0.9.4`, `core-foundation-sys 0.8.7`, `core-graphics 0.23.2`, `core-graphics-types 0.1.3`, `cosmic-text 0.19.0`, `cpufeatures 0.2.17`, `crc32fast 1.5.5`, `crossbeam-channel 0.5.17`, `crossbeam-deque 0.8.8`, `crossbeam-epoch 0.9.21`, `crossbeam-utils 0.8.23`, `crypto-common 0.1.7`, `csscolorparser 0.6.2`, `digest 0.10.7`, `displaydoc 0.2.7`, `dyn-clone 1.0.20`, `either 1.19.0`, `enumflags2 0.7.12`, `enumflags2_derive 0.7.12`, `errno 0.3.14`, `euclid 0.22.14`, `fdeflate 0.3.7`, `find-msvc-tools 0.1.15`, `fixedbitset 0.5.9`, `flate2 1.1.11`, `font-types 0.11.3`, `font-types 0.12.7`, `form_urlencoded 1.2.3`, `fs-err 3.3.2`, `futures-core 0.3.34`, `futures-io 0.3.34`, `futures-macro 0.3.34`, `futures-task 0.3.34`, `futures-util 0.3.34`, `getrandom 0.3.4`, `getrandom 0.4.3`, `gif 0.14.2`, `glob 0.3.4`, `half 2.7.1`, `hashbrown 0.15.5`, `hashbrown 0.16.1`, `hashbrown 0.17.1`, `heck 0.5.0`, `hermit-abi 0.5.3`, `hex 0.4.3`, `home 0.5.12`, `idna 1.1.0`, `image 0.25.9`, `image-webp 0.2.4`, `itertools 0.14.0`, `itoa 1.0.19`, `jni 0.22.4`, `jni-macros 0.22.4`, `jni-sys 0.3.1`, `jni-sys 0.4.1`, `jni-sys-macros 0.4.1`, `jobserver 0.1.35`, `js-sys 0.3.107`, `keyboard-types 0.8.3`, `lazy_static 1.5.1`, `libc 0.2.191`, `lock_api 0.4.14`, `log 0.4.35`, `memmap2 0.9.12`, `miow 0.6.1`, `multiversion 0.8.1`, `multiversion-macros 0.8.1`, `ndk 0.9.0`, `ndk-context 0.1.1`, `ndk-sys 0.6.0+11769913`, `num-bigint 0.4.8`, `num-derive 0.4.2`, `num-integer 0.1.47`, `num-rational 0.4.2`, `num-traits 0.2.19`, `once_cell 1.21.4`, `ordered-stream 0.2.0`, `parking_lot 0.12.5`, `parking_lot_core 0.9.12`, `paste 1.0.15`, `pastey 0.1.1`, `percent-encoding 2.3.2`, `pest 2.9.7`, `pest_derive 2.9.7`, `pest_generator 2.9.7`, `pest_meta 2.9.7`, `pest_stack_guard 1.0.1`, `petgraph 0.8.3`, `piper 0.2.5`, `pkg-config 0.3.34`, `png 0.17.16`, `png 0.18.1`, `ppv-lite86 0.2.21`, `proc-macro-crate 3.5.0`, `proc-macro2 1.0.107`, `profiling 1.0.18`, `profiling-procmacros 1.0.18`, `psm 0.1.32`, `quote 1.0.47`, `rand 0.8.8`, `rand 0.9.5`, `rand_chacha 0.9.0`, `rand_core 0.6.4`, `rand_core 0.9.5`, `rayon 1.12.0`, `rayon-core 1.13.0`, `read-fonts 0.37.0`, `read-fonts 0.41.0`, `regex 1.13.2`, `regex-automata 0.4.19`, `regex-syntax 0.8.12`, `rustc_version 0.4.1`, `rustversion 1.0.23`, `scopeguard 1.2.0`, `semver 1.0.28`, `serde 1.0.229`, `serde_core 1.0.229`, `serde_derive 1.0.229`, `serde_derive_internals 0.29.1`, `serde_json 1.0.157`, `serde_repr 0.1.21`, `serde_spanned 1.1.3`, `sha2 0.10.9`, `shlex 2.0.1`, `signal-hook 0.4.6`, `signal-hook-registry 1.4.8`, `simdutf8 0.1.5`, `siphasher 1.0.4`, `skrifa 0.40.0`, `skrifa 0.44.0`, `smallvec 1.16.5`, `smol_str 0.2.2`, `smol_str 0.3.2`, `softbuffer 0.4.8`, `stable_deref_trait 1.2.1`, `stacker 0.1.25`, `static_assertions 1.1.0`, `syn 1.0.109`, `syn 2.0.119`, `syn 3.0.10`, `sys-locale 0.3.2`, `target-features 0.1.6`, `tempfile 3.27.0`, `thiserror 1.0.69`, `thiserror 2.0.21`, `thiserror-impl 1.0.69`, `thiserror-impl 2.0.21`, `toml 1.2.1+spec-1.1.0`, `toml_datetime 1.1.3+spec-1.1.0`, `toml_edit 0.25.19+spec-1.1.0`, `toml_parser 1.1.5+spec-1.1.0`, `toml_writer 1.2.0+spec-1.1.0`, `ttf-parser 0.25.1`, `typenum 1.20.1`, `ucd-trie 0.1.8`, `unicode-bidi 0.3.18`, `unicode-script 0.5.9`, `unicode-segmentation 1.13.3`, `unicode-width 0.2.3`, `url 2.5.9`, `wasm-bindgen 0.2.130`, `wasm-bindgen-futures 0.4.80`, `wasm-bindgen-macro 0.2.130`, `wasm-bindgen-macro-support 0.2.130`, `wasm-bindgen-shared 0.2.130`, `web-sys 0.3.107`, `web-time 1.1.0`, `weezl 0.1.12`, `widestring 1.2.1`, `windows 0.58.0`, `windows 0.62.2`, `windows-collections 0.3.2`, `windows-core 0.58.0`, `windows-core 0.62.2`, `windows-future 0.3.2`, `windows-implement 0.58.0`, `windows-implement 0.60.2`, `windows-interface 0.58.0`, `windows-interface 0.59.3`, `windows-link 0.2.1`, `windows-numerics 0.3.1`, `windows-result 0.2.0`, `windows-result 0.4.1`, `windows-strings 0.1.0`, `windows-strings 0.5.1`, `windows-sys 0.52.0`, `windows-sys 0.59.0`, `windows-sys 0.61.2`, `windows-targets 0.52.6`, `windows-threading 0.2.1`, `windows_aarch64_gnullvm 0.52.6`, `windows_aarch64_msvc 0.52.6`, `windows_i686_gnu 0.52.6`, `windows_i686_gnullvm 0.52.6`, `windows_i686_msvc 0.52.6`, `windows_x86_64_gnu 0.52.6`, `windows_x86_64_gnullvm 0.52.6`, `windows_x86_64_msvc 0.52.6`, `wl-clipboard-rs 0.9.5`, `x11rb 0.13.2`, `x11rb-protocol 0.13.2`

### MIT (138)

`aligned-vec 0.6.4`, `android-properties 0.2.2`, `arg_enum_proc_macro 0.3.4`, `av-scenechange 0.14.1`, `block2 0.5.1`, `block2 0.6.2`, `built 0.8.1`, `bytes 1.12.1`, `calloop 0.13.0`, `calloop-wayland-source 0.3.0`, `cargo_metadata 0.23.1`, `cfg_aliases 0.1.1`, `cfg_aliases 0.2.2`, `color_quant 1.1.0`, `combine 4.6.9`, `core_maths 0.1.1`, `crunchy 0.2.4`, `deltae 0.3.2`, `dispatch 0.2.0`, `dlib 0.5.3`, `drm 0.14.1`, `drm-ffi 0.9.1`, `drm-fourcc 2.2.0`, `drm-sys 0.8.1`, `endi 1.1.1`, `equator 0.4.2`, `equator-macro 0.4.2`, `fancy-regex 0.14.0`, `fax 0.2.7`, `filedescriptor 0.8.3`, `fontdb 0.23.0`, `generic-array 0.14.7`, `goblin 0.8.2`, `harfrust 0.5.2`, `interpolate_name 0.2.4`, `lab 0.11.0`, `libm 0.2.16`, `libredox 0.1.25`, `loop9 0.1.5`, `lru 0.16.4`, `maybe-rayon 0.1.1`, `memoffset 0.9.1`, `new_debug_unreachable 1.0.6`, `nix 0.28.0`, `nix 0.29.0`, `nix 0.32.0`, `nom 7.1.3`, `nom 8.0.0`, `noop_proc_macro 0.3.0`, `objc-sys 0.3.5`, `objc2 0.5.3`, `objc2 0.6.5`, `objc2-app-kit 0.2.2`, `objc2-cloud-kit 0.2.2`, `objc2-contacts 0.2.2`, `objc2-core-data 0.2.2`, `objc2-core-image 0.2.2`, `objc2-core-location 0.2.2`, `objc2-encode 4.1.0`, `objc2-foundation 0.2.2`, `objc2-foundation 0.3.2`, `objc2-link-presentation 0.2.2`, `objc2-metal 0.2.2`, `objc2-quartz-core 0.2.2`, `objc2-symbols 0.2.2`, `objc2-ui-kit 0.2.2`, `objc2-uniform-type-identifiers 0.2.2`, `objc2-user-notifications 0.2.2`, `orbclient 0.3.55`, `ordered-float 4.6.0`, `os_pipe 1.2.4`, `phf 0.11.3`, `phf 0.14.0`, `phf_codegen 0.11.3`, `phf_generator 0.11.3`, `phf_generator 0.14.0`, `phf_macros 0.11.3`, `phf_macros 0.14.0`, `phf_shared 0.11.3`, `phf_shared 0.14.0`, `portable-pty 0.9.0`, `quick-xml 0.41.0`, `redox_syscall 0.4.1`, `redox_syscall 0.5.18`, `redox_syscall 0.9.5`, `rfd 0.17.2`, `rgb 0.8.53`, `schemars 0.8.22`, `schemars_derive 0.8.22`, `scroll 0.12.0`, `scroll_derive 0.12.1`, `sctk-adwaita 0.10.1`, `simd-adler32 0.3.10`, `simd_helpers 0.1.1`, `slab 0.4.12`, `smawk 0.3.3`, `smithay-client-toolkit 0.19.2`, `strict-num 0.1.1`, `strsim 0.11.1`, `synstructure 0.14.0`, `termios 0.3.3`, `textwrap 0.16.2`, `tiff 0.10.3`, `tokio 1.54.1`, `tracing 0.1.44`, `tracing-attributes 0.1.31`, `tracing-core 0.1.36`, `tree_magic_mini 3.2.2`, `uds_windows 1.2.1`, `vt100 0.18.1`, `wayland-backend 0.3.17`, `wayland-client 0.31.15`, `wayland-csd-frame 0.3.0`, `wayland-cursor 0.31.14`, `wayland-protocols 0.32.12`, `wayland-protocols-plasma 0.3.12`, `wayland-protocols-wlr 0.3.12`, `wayland-scanner 0.31.11`, `wayland-sys 0.31.11`, `weedle2 5.0.0`, `winnow 1.0.5`, `winreg 0.10.1`, `winresource 0.1.34`, `x11-dl 2.21.0`, `xcursor 0.3.11`, `xkbcommon-dl 0.4.2`, `y4m 0.8.0`, `zbus 5.19.0`, `zbus-lockstep 0.5.2`, `zbus-lockstep-macros 0.5.2`, `zbus_macros 5.19.0`, `zbus_names 4.3.5`, `zbus_xml 5.2.1`, `zcheapstr 1.4.0`, `zmij 1.0.23`, `zvariant 5.15.1`, `zvariant_derive 5.15.1`, `zvariant_utils 4.2.0`

### Apache-2.0 OR MIT (44)

`async-channel 2.5.0`, `async-executor 1.14.1`, `async-io 2.6.0`, `async-lock 3.5.0`, `async-process 2.5.0`, `async-signal 0.2.14`, `async-task 4.7.1`, `atomic-waker 1.1.2`, `atspi 0.29.0`, `atspi-common 0.13.0`, `atspi-proxies 0.13.0`, `autocfg 1.5.1`, `bit-set 0.8.0`, `bit-vec 0.8.0`, `blocking 1.7.0`, `concurrent-queue 2.5.0`, `ctor 0.10.1`, `dtor 0.8.1`, `equivalent 1.0.3`, `event-listener 5.4.2`, `event-listener-strategy 0.5.4`, `fastrand 2.5.0`, `futures-lite 2.6.1`, `global-hotkey 0.10.0`, `idna_adapter 1.2.2`, `indexmap 2.14.2`, `linebender_resource_handle 0.1.1`, `no_std_io2 0.9.4`, `object 0.39.1`, `parking 2.2.1`, `pin-project 1.1.13`, `pin-project-internal 1.1.13`, `pin-project-lite 0.2.17`, `polling 3.11.0`, `rustc-hash 2.1.3`, `simd_cesu8 1.2.0`, `swash 0.2.10`, `utf8_iter 1.1.0`, `utf8parse 0.2.2`, `utf_types 1.0.0`, `uuid 1.29.3`, `vte 0.15.0`, `yazi 0.2.2`, `zeno 0.3.3`

### MIT/Apache-2.0 (21)

`bitflags 1.3.2`, `bitstream-io 4.10.0`, `ctrlc 3.5.3`, `downcast-rs 1.2.1`, `fixedbitset 0.4.2`, `foreign-types 0.5.0`, `foreign-types-macros 0.2.4`, `foreign-types-shared 0.3.1`, `humansize 2.1.3`, `memmem 0.1.1`, `minimal-lexical 0.2.1`, `plain 0.2.3`, `qoi 0.4.1`, `quick-error 2.0.1`, `rangemap 1.8.0`, `scoped-tls 1.0.1`, `shell-words 1.1.1`, `version_check 0.9.5`, `winapi 0.3.9`, `winapi-i686-pc-windows-gnu 0.4.0`, `winapi-x86_64-pc-windows-gnu 0.4.0`

### Unicode-3.0 (18)

`icu_collections 2.4.0`, `icu_locale_core 2.4.0`, `icu_normalizer 2.4.0`, `icu_normalizer_data 2.4.0`, `icu_properties 2.4.0`, `icu_properties_data 2.4.0`, `icu_provider 2.4.0`, `litemap 0.8.3`, `potential_utf 0.1.6`, `tinystr 0.8.5`, `writeable 0.6.4`, `yoke 0.8.4`, `yoke-derive 0.8.4`, `zerofrom 0.1.8`, `zerofrom-derive 0.1.8`, `zerotrie 0.2.5`, `zerovec 0.11.9`, `zerovec-derive 0.11.7`

### Zlib OR Apache-2.0 OR MIT (11)

`bytemuck 1.25.2`, `bytemuck_derive 1.12.1`, `dispatch2 0.3.1`, `objc2-app-kit 0.3.2`, `objc2-core-foundation 0.3.2`, `objc2-core-graphics 0.3.2`, `objc2-core-location 0.3.2`, `objc2-io-surface 0.3.2`, `objc2-quartz-core 0.3.2`, `objc2-user-notifications 0.3.2`, `tinyvec 1.13.3`

### MIT OR Apache-2.0 OR Zlib (9)

`cursor-icon 1.2.0`, `raw-window-handle 0.6.2`, `tiny-xlib 0.2.5`, `xkeysym 0.2.1`, `zune-core 0.4.12`, `zune-core 0.5.3`, `zune-inflate 0.2.54`, `zune-jpeg 0.4.21`, `zune-jpeg 0.5.15`

### Apache-2.0 (8)

`ab_glyph 0.2.32`, `ab_glyph_rasterizer 0.1.10`, `accesskit_winit 0.34.3`, `alacritty_terminal 0.26.0`, `gethostname 1.1.0`, `owned_ttf_parser 0.25.1`, `unicode-linebreak 0.1.5`, `winit 0.30.13`

### Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT (8)

`linux-raw-sys 0.12.1`, `linux-raw-sys 0.4.15`, `linux-raw-sys 0.9.4`, `rustix 0.38.44`, `rustix 1.1.6`, `rustix-openpty 0.2.0`, `wasip2 1.0.1+wasi-0.2.4`, `wit-bindgen 0.46.0`

### MPL-2.0 (8)

`uniffi 0.32.2`, `uniffi_bindgen 0.32.2`, `uniffi_core 0.32.2`, `uniffi_internal_macros 0.32.2`, `uniffi_macros 0.32.2`, `uniffi_meta 0.32.2`, `uniffi_pipeline 0.32.2`, `uniffi_udl 0.32.2`

### BSD-3-Clause (6)

`avif-serialize 0.8.9`, `exr 1.74.3`, `lebe 0.5.3`, `ravif 0.12.0`, `tiny-skia 0.11.4`, `tiny-skia-path 0.11.4`

### BSD-2-Clause (4)

`arrayref 0.3.9`, `av1-grain 0.2.5`, `rav1e 0.8.1`, `v_frame 0.3.9`

### Unlicense OR MIT (4)

`aho-corasick 1.1.5`, `byteorder-lite 0.1.0`, `memchr 2.8.3`, `winapi-util 0.1.11`

### Zlib (4)

`foldhash 0.1.5`, `foldhash 0.2.0`, `slotmap 1.1.1`, `zlib-rs 0.6.8`

### Apache-2.0/MIT (3)

`pollster 0.4.0`, `shared_library 0.1.9`, `signal-hook 0.3.18`

### MIT OR Zlib OR Apache-2.0 (3)

`miniz_oxide 0.7.4`, `miniz_oxide 0.8.9`, `miniz_oxide 0.9.1`

### (MIT OR Apache-2.0) AND Unicode-3.0 (2)

`unicode-ident 1.0.27`, `unicode-normalization 0.1.26`

### 0BSD (2)

`doctest-file 1.1.1`, `recvmsg 1.0.0`

### 0BSD OR MIT OR Apache-2.0 (2)

`adler 1.0.2`, `adler2 2.0.1`

### BSD-2-Clause OR Apache-2.0 OR MIT (2)

`zerocopy 0.8.63`, `zerocopy-derive 0.8.63`

### BSD-3-Clause OR Apache-2.0 (2)

`moxcms 0.7.11`, `pxfm 0.1.30`

### BSD-3-Clause OR MIT OR Apache-2.0 (2)

`num_enum 0.7.6`, `num_enum_derive 0.7.6`

### BSL-1.0 (2)

`clipboard-win 5.4.3`, `error-code 3.4.0`

### MIT OR Apache-2.0 OR LGPL-2.1-or-later (2)

`r-efi 5.3.0`, `r-efi 6.0.0`

### Unlicense/MIT (2)

`same-file 1.0.6`, `walkdir 2.5.0`

### (MIT OR Apache-2.0) AND NCSA (1)

`libfuzzer-sys 0.4.13`

### 0BSD OR Apache-2.0 (1)

`interprocess 2.4.8`

### Apache-2.0 / MIT (1)

`fnv 1.0.7`

### Apache-2.0 AND MIT (1)

`dpi 0.1.2`

### Apache-2.0 OR GPL-2.0-only (1)

`self_cell 1.3.0`

### Apache-2.0 WITH LLVM-exception (1)

`ar_archive_writer 0.5.5`

### BSD-2-Clause OR Apache-2.0 (1)

`serial2 0.2.39`

### CC0-1.0 OR Apache-2.0 (1)

`imgref 1.12.3`

### ISC (1)

`libloading 0.8.9`

### WTFPL (1)

`terminfo 0.9.0`

## License texts

- Apache-2.0: [`LICENSES/Apache-2.0.txt`](LICENSES/Apache-2.0.txt) — copied from `shlex-2.0.1/LICENSE-APACHE`
- BSD-2-Clause: [`LICENSES/BSD-2-Clause.txt`](LICENSES/BSD-2-Clause.txt) — copied from `zerocopy-derive-0.8.63/LICENSE-BSD`
- BSD-3-Clause: [`LICENSES/BSD-3-Clause.txt`](LICENSES/BSD-3-Clause.txt) — copied from `num_enum-0.7.6/LICENSE-BSD`
- BSL-1.0: [`LICENSES/BSL-1.0.txt`](LICENSES/BSL-1.0.txt) — copied from `https://www.boost.org/LICENSE_1_0.txt`
- ISC: [`LICENSES/ISC.txt`](LICENSES/ISC.txt) — copied from `libloading-0.8.9/LICENSE`
- MIT: [`LICENSES/MIT.txt`](LICENSES/MIT.txt) — copied from `shlex-2.0.1/LICENSE-MIT`
- MPL-2.0: [`LICENSES/MPL-2.0.txt`](LICENSES/MPL-2.0.txt) — copied from `https://www.mozilla.org/media/MPL/2.0/index.txt`
- Unicode-3.0: [`LICENSES/Unicode-3.0.txt`](LICENSES/Unicode-3.0.txt) — copied from `unicode-ident-1.0.27/LICENSE-UNICODE`
- Zlib: [`LICENSES/Zlib.txt`](LICENSES/Zlib.txt) — copied from `zune-core-0.5.3/LICENSE-ZLIB`

Not bundled because no verbatim copy was available offline; the canonical text is the authority:

- NCSA: SPDX license list

WTFPL, Unlicense, CC0-1.0 and 0BSD impose no attribution requirement; they are listed by name only.
