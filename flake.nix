{
  description = "Elementium — Tauri-based Element Desktop replacement with native WebRTC";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs = { self, nixpkgs, flake-utils, rust-overlay }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        overlays = [ (import rust-overlay) ];
        pkgs = import nixpkgs { inherit system overlays; };

        rustToolchain = pkgs.rust-bin.stable.latest.default.override {
          extensions = [ "rust-src" "rust-analyzer" "clippy" ];
          # The browser build of crates/elementium-app (R1 criterion 3).
          targets = [ "wasm32-unknown-unknown" ];
        };

        # Nightly toolchain for the opt-in fast-compile shell (R12). Cranelift builds the
        # workspace crates; dependencies stay on LLVM. Never used by CI or the default shell.
        nightlyToolchain = pkgs.rust-bin.nightly.latest.default.override {
          extensions = [ "rust-src" "rust-analyzer" "clippy" "rustc-codegen-cranelift-preview" ];
        };

        # Native libraries needed at build time
        nativeBuildInputsFor = toolchain: with pkgs; [
          toolchain
          pkg-config
          gobject-introspection
          wrapGAppsHook3
          nodejs_22
          pnpm
          # Browser-driving tests: a real Chromium is the only way to exercise the
          # libwebrtc receive path (NetEq concealment, livekit's E2EE worker) that the
          # native Rust client cannot stand in for.
          playwright-driver.browsers
          cargo-tauri
          just
          llvmPackages.clang
          llvmPackages.libclang
          mold
          lld
          binaryen
        ];
        nativeBuildInputs = nativeBuildInputsFor rustToolchain;

        # Libraries needed for linking
        buildInputs = with pkgs; [
          # Tauri / GTK / WebKit
          at-spi2-atk
          atkmm
          cairo
          dbus
          gdk-pixbuf
          glib
          gtk3
          harfbuzz
          librsvg
          libsoup_3
          openssl
          pango
          webkitgtk_4_1

          # System tray
          libayatana-appindicator

          # Audio
          alsa-lib
          pipewire

          # Video
          libv4l
          libvpx
          libopus
          libjpeg

          # Hardware video encoding. VAAPI is the Linux interface to whatever the GPU
          # offers -- H.264, HEVC and AV1 on current AMD and Intel parts, none of which
          # includes VP8. `libva-utils` provides `vainfo`, which is how a human checks what
          # the machine can do without running the application.
          libva
          libva-utils

          # A reference decoder, for checking what our own encoder produces. Asserting the
          # NAL types in a bitstream proves it is shaped like H.264; only a decoder that
          # reconstructs the picture proves it *is* H.264. Not linked against -- it is used
          # by tests as a command.
          ffmpeg

          # GStreamer (needed by WebKitGTK for media playback)
          #
          # `bad` and `libav` are here for H.264, and their absence was measured rather than
          # assumed. WebKitGTK decodes through GStreamer, so this list decides what the page
          # can decode: with only `base` and `good`, a probe in the running webview reported
          # `VP8=yes VP9=yes H.264=no` from both `VideoDecoder.isConfigSupported` and
          # `MediaSource.isTypeSupported`. VP8 and VP9 come from libvpx in `good`; neither
          # carries an H.264 decoder, so the application had none.
          #
          # Invisible until an SFU negotiates H.264 -- which this codebase supports encoding,
          # and went to some trouble to get right -- and then the far end's video simply
          # never appears, with nothing saying why.
          gst_all_1.gstreamer
          gst_all_1.gst-plugins-base
          gst_all_1.gst-plugins-good
          gst_all_1.gst-plugins-bad
          gst_all_1.gst-libav

          # Screen capture
          libx11
          libxrandr
          libxinerama
          libxcursor
          libxi

          # Bevy (crates/elementium-app): gamepad input (udev), the window system
          # (Wayland, xkbcommon), and the Vulkan loader wgpu opens at run time.
          udev
          wayland
          libxkbcommon
          vulkan-loader
        ];

        # Libraries needed on LD_LIBRARY_PATH at runtime during dev
        runtimeLibs = with pkgs; [
          webkitgtk_4_1
          gtk3
          libayatana-appindicator
          cairo
          gdk-pixbuf
          glib
          dbus
          openssl
          librsvg
          libsoup_3
          alsa-lib
          pipewire
          libvpx
          libopus
          libjpeg
          gst_all_1.gstreamer
          gst_all_1.gst-plugins-base
          gst_all_1.gst-plugins-good
          gst_all_1.gst-plugins-bad
          gst_all_1.gst-libav
          # Run-time libraries for crates/elementium-app and the codec it links in its
          # examples. winit and wgpu open several of these with dlopen.
          wayland
          libxkbcommon
          vulkan-loader
          # Opened at run time by the headset spike (R1 criterion 4). Not in buildInputs: that
          # would push NIX_CFLAGS_COMPILE past 128 KiB together with its build-platform copy,
          # and the clang wrapper then fails with "Argument list too long".
          openxr-loader
          udev
          libva
          # libstdc++ for openh264, which the codec crate builds from C++.
          stdenv.cc.cc.lib
          # System font discovery (named fonts, CJK fallback).
          fontconfig
          libx11
          # elementium-screen's X11 capture links it; lld adds no Nix rpath for it.
          libxcb
          libxcursor
          libxi
          libxrandr
        ];

        # Monado is the OpenXR runtime the headset spike runs against without hardware (R1
        # criterion 4, R8). Only its bin and share are exposed: putting the whole package in
        # the shell adds its include and lib paths to NIX_CFLAGS_COMPILE and NIX_LDFLAGS, and
        # the environment then overflows the argument limit when clang runs mktemp.
        monadoRuntime = pkgs.runCommand "monado-runtime" { } ''
          mkdir -p $out
          ln -s ${pkgs.monado}/bin $out/bin
          ln -s ${pkgs.monado}/share $out/share
        '';

        # wasm-bindgen-cli must equal the `wasm-bindgen` crate in Cargo.lock, and the locked
        # nixpkgs carries an older one. Built here rather than bumping nixpkgs; never
        # `cargo install`. When Cargo.lock moves, change `version` and refresh both hashes.
        wasmBindgenCli = pkgs.rustPlatform.buildRustPackage rec {
          pname = "wasm-bindgen-cli";
          version = "0.2.130";
          src = pkgs.fetchCrate {
            inherit pname version;
            hash = "sha256-9Og1O/6/VC3sc5hBjoIWBErmLW2UHGMsTQO+6+m/dng=";
          };
          cargoHash = "sha256-j81sUf1m5yXU4FJfGj7GV+hdqVCV8mRmNb0QIsMCjqw=";
          nativeBuildInputs = [ pkgs.pkg-config ];
          buildInputs = [ pkgs.openssl ];
          # The crate's tests need a browser and the network.
          doCheck = false;
        };

        # The browser build has no system fonts, and Bevy's default font draws accents and CJK
        # as boxes (R1 criterion 1), so `just web-build` ships these two, taken from nixpkgs and
        # cut down to what chat needs. Never downloaded, never committed.
        # Decided overnight, review: Noto Sans for Latin (Noto Sans CJK carries only part of
        # Latin Extended-A), Noto Sans CJK JP for kana and Han (face 0 of the TTC, so Han draws
        # in the Japanese forms), one weight each. Hangul is not covered: it would be a third
        # face, about 3 MB more. The unicode list is the knob if size matters more.
        webFonts = pkgs.runCommand "elementium-web-fonts"
          { nativeBuildInputs = [ pkgs.python3Packages.fonttools ]; }
          ''
            mkdir -p $out
            pyftsubset ${pkgs.noto-fonts}/share/fonts/noto/NotoSans.ttf \
              --unicodes='U+0020-007E,U+00A0-024F,U+0300-036F,U+0370-03FF,U+0400-04FF,U+1E00-1EFF,U+2000-206F,U+20A0-20CF,U+2190-21FF' \
              --layout-features='kern,liga,locl,ccmp,mark,mkmk' --output-file=latin-var.ttf
            fonttools varLib.instancer latin-var.ttf wght=400 wdth=100 -o $out/NotoSans-Regular.subset.ttf
            pyftsubset ${pkgs.noto-fonts-cjk-sans}/share/fonts/opentype/noto-cjk/NotoSansCJK-VF.otf.ttc \
              --font-number=0 \
              --unicodes='U+3000-30FF,U+31F0-31FF,U+4E00-9FFF,U+FF00-FFEF' \
              --layout-features='kern,liga,locl,ccmp,mark,mkmk' --output-file=cjk-var.otf
            fonttools varLib.instancer cjk-var.otf wght=400 -o $out/NotoSansCJKjp-Regular.subset.otf
            # Colour emoji, whole: CBDT bitmaps Bevy draws in colour, ~10 MB. Not subset, so every
            # emoji the picker offers draws; the app loads it after the text fonts.
            cp ${pkgs.noto-fonts-color-emoji}/share/fonts/noto/NotoColorEmoji.ttf $out/
          '';

        mkDevShell = { toolchain, extraPackages ? [ ], extraHook ? "" }: pkgs.mkShell {
          nativeBuildInputs = nativeBuildInputsFor toolchain;
          inherit buildInputs;
          # Dev-only tools, kept out of the package build's inputs. cargo-mutants checks
          # that the tests can fail (constitution III): `just mutants-diff`.
          packages = [
            pkgs.cargo-mutants
            # Runs the app with live code patching: `just dev-hot`. Its version must match the
            # `subsecond` crate in Cargo.lock, or patches are refused.
            pkgs.dioxus-cli
            monadoRuntime
            wasmBindgenCli
            # Headless browser and driver for `wasm-bindgen-test-runner`; tests only.
            pkgs.chromedriver
            pkgs.chromium
          ] ++ extraPackages;

          shellHook = ''
            # `cargo test --target wasm32-unknown-unknown` runs tests in a headless browser.
            export CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER="wasm-bindgen-test-runner"
            # Pin the browser: chromedriver refuses a system Chrome of another version.
            export WASM_BINDGEN_TEST_WEBDRIVER_JSON="${pkgs.writeText "webdriver.json" (builtins.toJSON {
              "goog:chromeOptions" = {
                binary = "${pkgs.chromium}/bin/chromium";
                args = [ "--no-sandbox" ];
              };
            })}"
            export LD_LIBRARY_PATH="${pkgs.lib.makeLibraryPath runtimeLibs}:$LD_LIBRARY_PATH"
            # A binary built with `--features dev` links Bevy as a dylib, and that dylib
            # needs the toolchain's own std dylib. `cargo run` sets this up; a binary
            # started directly does not.
            export LD_LIBRARY_PATH="$(rustc --print target-libdir):$LD_LIBRARY_PATH"
            export XDG_DATA_DIRS="${pkgs.gsettings-desktop-schemas}/share/gsettings-schemas/${pkgs.gsettings-desktop-schemas.name}:${pkgs.gtk3}/share/gsettings-schemas/${pkgs.gtk3.name}:$XDG_DATA_DIRS"
            export GIO_EXTRA_MODULES="${pkgs.glib-networking}/lib/gio/modules"
            export LIBCLANG_PATH="${pkgs.llvmPackages.libclang.lib}/lib"
            # Use the nix-provided browsers; playwright must not download its own.
            export PLAYWRIGHT_BROWSERS_PATH="${pkgs.playwright-driver.browsers}"
            export PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1
            # The fonts `just web-build` ships with the browser build.
            export ELEMENTIUM_WEB_FONTS="${webFonts}"
            # Every plugin set the webview may need, not the two it happened to be given.
            # A missing decoder does not fail loudly here: the codec is simply reported
            # unsupported, and a participant's video never appears.
            export GST_PLUGIN_PATH="${pkgs.lib.makeSearchPath "lib/gstreamer-1.0" [
              pkgs.gst_all_1.gst-plugins-base
              pkgs.gst_all_1.gst-plugins-good
              pkgs.gst_all_1.gst-plugins-bad
              pkgs.gst_all_1.gst-libav
            ]}''${GST_PLUGIN_PATH:+:$GST_PLUGIN_PATH}"
          '' + extraHook;
        };

      in {
        devShells.default = mkDevShell { toolchain = rustToolchain; };

        # Opt-in fast-compile shell (R12): `nix develop .#nightly`. The cargo wrapper adds
        # .cargo/nightly.toml (Cranelift for workspace crates, -Zshare-generics, -Zthreads)
        # to every cargo call, so nothing outside this shell sees those settings.
        devShells.nightly = mkDevShell {
          toolchain = nightlyToolchain;
          extraPackages = [
            (pkgs.writeShellScriptBin "cargo" ''
              exec ${nightlyToolchain}/bin/cargo --config "''${ELEMENTIUM_ROOT:?}/.cargo/nightly.toml" "$@"
            '')
          ];
          extraHook = ''
            export ELEMENTIUM_ROOT="$PWD"
          '';
        };

        # Run a snapshot of Elementium: `nix run`
        #
        # Why a snapshot runner rather than a hermetic package. Tauri embeds the frontend
        # into the binary at build time, and this project's frontend is `element-web-dist`
        # -- 134MB, gitignored, produced by `scripts/prepare-build.sh`, which downloads an
        # Element Web release and builds the shims with pnpm. A `nix build` that produced it
        # would need that download pinned as a fixed-output derivation with a hash that
        # changes on every Element Web bump, which is real work and a separate change.
        #
        # What this gives instead is the thing the snapshot is *for*: a build frozen at a
        # moment, runnable while the working tree keeps moving. Snapshots live outside the
        # repo, so `git checkout`, a rebuild, or an unfinished refactor cannot disturb one
        # that is already running.
        apps.default = {
          type = "app";
          program = "${pkgs.writeShellApplication {
            name = "elementium-snapshot";
            runtimeInputs = [ pkgs.coreutils ];
            text = ''
              root="''${ELEMENTIUM_SNAPSHOTS:-$HOME/.local/share/elementium/snapshots}"
              latest="$root/latest"
              if [ ! -x "$latest/elementium" ]; then
                echo "No Elementium snapshot found in $root." >&2
                echo "Build one with:  nix run .#snapshot" >&2
                exit 1
              fi
              echo "Running snapshot: $(readlink -f "$latest")" >&2
              # The snapshot is a bare, unwrapped binary, so it finds none of its dynamic
              # libraries on its own -- it worked at all only from inside the dev shell,
              # which is the one environment a frozen snapshot should not need. Without
              # this it dies loading libayatana-appindicator before the window exists.
              export LD_LIBRARY_PATH="${pkgs.lib.makeLibraryPath runtimeLibs}''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
              export XDG_DATA_DIRS="${pkgs.gsettings-desktop-schemas}/share/gsettings-schemas/${pkgs.gsettings-desktop-schemas.name}:${pkgs.gtk3}/share/gsettings-schemas/${pkgs.gtk3.name}''${XDG_DATA_DIRS:+:$XDG_DATA_DIRS}"
              # TLS for the WebKit network stack: without it every https request fails.
              export GIO_EXTRA_MODULES="${pkgs.glib-networking}/lib/gio/modules"
              # The decoders the webview can offer the page.
              #
              # Set here as well as in the dev shell, because this is the environment the
              # application is actually run in and the two had drifted: the shell listed the
              # plugins and this did not. Being on `LD_LIBRARY_PATH` is not enough --
              # GStreamer finds plugins by this path, and a set it cannot find is a codec the
              # page is told is unsupported, which surfaces only as a participant whose video
              # never appears.
              export GST_PLUGIN_PATH="${pkgs.lib.makeSearchPath "lib/gstreamer-1.0" [
                pkgs.gst_all_1.gst-plugins-base
                pkgs.gst_all_1.gst-plugins-good
                pkgs.gst_all_1.gst-plugins-bad
                pkgs.gst_all_1.gst-libav
              ]}''${GST_PLUGIN_PATH:+:$GST_PLUGIN_PATH}"
              exec "$latest/elementium" "$@"
            '';
          }}/bin/elementium-snapshot";
        };

        # Build a new snapshot: `nix run .#snapshot`
        #
        # Runs the ordinary release build inside the dev shell, then copies the result out
        # of the tree. Copied rather than symlinked on purpose: a symlink into `target/`
        # would make the "snapshot" change under the user the next time anything is rebuilt,
        # which is exactly what it exists to prevent.
        apps.snapshot = {
          type = "app";
          program = "${pkgs.writeShellApplication {
            name = "elementium-take-snapshot";
            runtimeInputs = [ pkgs.coreutils pkgs.nix pkgs.git ];
            text = ''
              repo="''${ELEMENTIUM_REPO:-$PWD}"
              if [ ! -f "$repo/src-tauri/tauri.conf.json" ]; then
                echo "Run this from the Elementium checkout, or set ELEMENTIUM_REPO." >&2
                exit 1
              fi
              root="''${ELEMENTIUM_SNAPSHOTS:-$HOME/.local/share/elementium/snapshots}"
              stamp="$(date -u +%Y%m%dT%H%M%SZ)"
              rev="$(git -C "$repo" rev-parse --short HEAD 2>/dev/null || echo nogit)"
              dest="$root/$stamp-$rev"

              echo "Building a release snapshot from $repo ($rev)..." >&2
              # `--no-bundle`: a snapshot wants the binary, and bundling additionally builds
              # an AppImage, which fails on NixOS because linuxdeploy expects
              # /usr/bin/xdg-open. The binary is what gets run here either way.
              ( cd "$repo" && nix develop -c cargo tauri build --no-bundle )

              binary="$repo/target/release/elementium"
              if [ ! -x "$binary" ]; then
                echo "The build did not produce $binary." >&2
                exit 1
              fi
              mkdir -p "$dest"
              cp "$binary" "$dest/elementium"
              git -C "$repo" rev-parse HEAD > "$dest/REVISION" 2>/dev/null || true
              ln -sfn "$dest" "$root/latest"
              echo "Snapshot ready: $dest" >&2
              echo "Run it with:    nix run" >&2
            '';
          }}/bin/elementium-take-snapshot";
        };

        packages.default = pkgs.rustPlatform.buildRustPackage {
          pname = "elementium";
          version = "0.1.0";
          src = ./.;
          cargoLock.lockFile = ./Cargo.lock;

          inherit nativeBuildInputs buildInputs;

          # Will be filled in when we have a real build
          meta = with pkgs.lib; {
            description = "Tauri-based Element Desktop replacement with native WebRTC";
            license = licenses.agpl3Plus;
            platforms = platforms.linux;
          };
        };
      }
    );
}
