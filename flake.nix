{
  description = "Elementium — a 3D Matrix client in Rust with native calls and screen sharing";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    # crane: CI builds the workspace's compiled dependencies once, as a store path
    # (`cargoArtifacts`) that every check reuses, the way pharos does.
    crane.url = "github:ipetkov/crane";
  };

  outputs = { self, nixpkgs, flake-utils, rust-overlay, crane }:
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
          # opus 0.4 builds its bundled libopus with cmake.
          cmake
          pkg-config
          nodejs_22
          pnpm
          # Browser-driving tests: a real Chromium is the only way to exercise the
          # libwebrtc receive path (NetEq concealment, livekit's E2EE worker) that the
          # native Rust client cannot stand in for.
          playwright-driver.browsers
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
          dbus
          openssl
          # System font discovery (named fonts, CJK fallback): yeslogic-fontconfig-sys.
          fontconfig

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

          # Screen capture
          # elementium-screen's X11 capture links it.
          # elementium-screen links it; gtk3 used to bring it in.
          libxcb
          libxrandr
          libxinerama
          libxcursor
          libxi
          # xcap's Wayland backend (libwayshot-xcap) links EGL through khronos-egl,
          # whose build script asks pkg-config for egl.pc.
          libGL
          # libwayshot-xcap also links libgbm for its DMA-BUF capture path.
          libgbm

          # Bevy (crates/elementium-app): gamepad input (udev), the window system
          # (Wayland, xkbcommon), and the Vulkan loader wgpu opens at run time.
          udev
          wayland
          libxkbcommon
          vulkan-loader
        ];

        # Libraries needed on LD_LIBRARY_PATH at runtime during dev
        runtimeLibs = with pkgs; [
          dbus
          openssl
          alsa-lib
          pipewire
          libvpx
          libopus
          libjpeg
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
            # Advisories, licences, banned crates and allowed sources: `just deny` (deny.toml).
            pkgs.cargo-deny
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
            export LIBCLANG_PATH="${pkgs.llvmPackages.libclang.lib}/lib"
            # Use the nix-provided browsers; playwright must not download its own.
            export PLAYWRIGHT_BROWSERS_PATH="${pkgs.playwright-driver.browsers}"
            export PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1
            # The fonts `just web-build` ships with the browser build.
            export ELEMENTIUM_WEB_FONTS="${webFonts}"
          '' + extraHook;
        };

        # CI checks, built in the Nix store. `just ci` stays the local entry point; these run
        # the same commands. The compiled dependencies are one derivation keyed only on
        # Cargo.toml/Cargo.lock, so a CI run rebuilds just the workspace crates, and the home
        # runner's host store keeps them between runs (`ciWarmRoots`).
        craneLib = (crane.mkLib pkgs).overrideToolchain rustToolchain;
        ciArgs = {
          pname = "elementium-ci";
          version = "0.1.0";
          # A git flake's `./.` holds only tracked files: no target/.
          src = ./.;
          strictDeps = true;
          inherit nativeBuildInputs buildInputs;
          # Same profile and features as `just lint` and `just smoke`.
          CARGO_PROFILE = "dev";
          # No debuginfo in CI: clippy and the smoke test never read it, and it is most of
          # the size of a dev target dir. Smaller artifacts mean less to store and unpack.
          CARGO_PROFILE_DEV_DEBUG = "0";
          # Keep the compiled dependencies as a plain directory and have each check
          # symlink its rlibs from the store, instead of unpacking a full zstd copy of the
          # target dir into every build. Several checks across up to 4 runners unpacking
          # at once filled the builder's disk ("No space left on device", 2026-11-29).
          installCargoArtifactsMode = "use-symlink";
          cargoExtraArgs = "--locked --features elementium-app/fake";
          # .cargo/config.toml names scripts/cc-lld.sh as the linker, and crane's dummy
          # source for the dependency build leaves scripts/ out, so point cargo at the
          # same driver from the store.
          CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER = "${pkgs.writeShellScript "cc-lld" ''
            exec ${pkgs.llvmPackages.clang}/bin/clang -fuse-ld=lld "$@"
          ''}";
          LIBCLANG_PATH = "${pkgs.llvmPackages.libclang.lib}/lib";
        };
        # crane's dummy source replaces every crate's code with an empty stub, the vendored
        # crates under vendor/ too, but those are dependencies that other dependencies call
        # into (bevy_internal needs bevy_winit's `WinitPlugin`). Put their real source back.
        dummySrcWithVendor = lib: lib.mkDummySrc {
          src = ./.;
          extraDummyScript = ''
            rm -rf $out/vendor
            cp -r --no-preserve=mode ${./vendor} $out/vendor
          '';
        };
        ciDeps = craneLib.buildDepsOnly (ciArgs // { dummySrc = dummySrcWithVendor craneLib; });
        ciClippy = craneLib.cargoClippy (ciArgs // {
          cargoArtifacts = ciDeps;
          cargoClippyExtraArgs = "--workspace --all-targets -- -D warnings";
          # The check's pass/fail is all CI needs; storing its target dir is waste.
          doInstallCargoArtifacts = false;
        });
        # `just smoke`: start the app once, headless, over the client fake.
        ciSmoke = craneLib.cargoTest (ciArgs // {
          cargoArtifacts = ciDeps;
          cargoExtraArgs = "--locked";
          cargoTestExtraArgs = "-p elementium-app --features fake --test app_assembly";
          DBUS_SESSION_BUS_ADDRESS = "unix:path=/nonexistent";
          doInstallCargoArtifacts = false;
        });

      in {
        devShells.default = mkDevShell { toolchain = rustToolchain; };

        checks = {
          clippy = ciClippy;
          smoke = ciSmoke;
        };

        # Pinned by CI under the host's gcroots so its auto-GC keeps the compiled
        # dependencies and the dev shell between ephemeral runners.
        packages.ciWarmRoots = pkgs.linkFarm "elementium-ci-warm-roots" [
          { name = "deps"; path = ciDeps; }
          { name = "devshell"; path = self.devShells.${system}.default.inputDerivation; }
        ];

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
        # A snapshot is a release build copied out of the tree, not a hermetic package.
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
              # The snapshot is a bare, unwrapped binary: winit and wgpu open these with dlopen.
              export LD_LIBRARY_PATH="${pkgs.lib.makeLibraryPath runtimeLibs}''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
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
              if [ ! -f "$repo/crates/elementium-app/Cargo.toml" ]; then
                echo "Run this from the Elementium checkout, or set ELEMENTIUM_REPO." >&2
                exit 1
              fi
              root="''${ELEMENTIUM_SNAPSHOTS:-$HOME/.local/share/elementium/snapshots}"
              stamp="$(date -u +%Y%m%dT%H%M%SZ)"
              rev="$(git -C "$repo" rev-parse --short HEAD 2>/dev/null || echo nogit)"
              dest="$root/$stamp-$rev"

              echo "Building a release snapshot from $repo ($rev)..." >&2
              ( cd "$repo" && nix develop -c cargo build --release -p elementium-app )

              binary="$repo/target/release/elementium-app"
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

        # The installable app: `nix build`, or a flake input of a Home Manager config (the Steam
        # Frame builds it on the headset, aarch64-linux). Lean on purpose: none of the dev shell's
        # browsers, node or wasm tooling, which a release binary never needs and which do not all
        # exist on aarch64. crane rather than buildRustPackage, so the git dependency in
        # Cargo.lock (bevy_oxr) needs no hand-kept outputHashes.
        #
        # The binary is wrapped with the libraries winit and wgpu dlopen. GPU drivers are not
        # included: on NixOS they come from /run/opengl-driver; elsewhere the consumer wraps
        # this package with a Mesa of its own (nixGL or similar).
        packages.default = self.packages.${system}.photon;
        packages.photon =
          let
            packageCraneLib = (crane.mkLib pkgs).overrideToolchain pkgs.rust-bin.stable.latest.minimal;
            packageArgs = {
              pname = "photon";
              version = "0.1.0";
              src = ./.;
              strictDeps = true;
              nativeBuildInputs = with pkgs; [
                cmake
                pkg-config
                llvmPackages.clang
                lld
                makeWrapper
                copyDesktopItems
              ];
              inherit buildInputs;
              cargoExtraArgs = "--locked -p elementium-app";
              # The workspace tests need the client fake and a display; CI runs them.
              doCheck = false;
              LIBCLANG_PATH = "${pkgs.llvmPackages.libclang.lib}/lib";
              # .cargo/config.toml names scripts/cc-lld.sh for x86_64, which crane's dummy source
              # for the dependency build leaves out (see ciArgs).
              CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER = "${pkgs.writeShellScript "cc-lld" ''
                exec ${pkgs.llvmPackages.clang}/bin/clang -fuse-ld=lld "$@"
              ''}";
            };
          in
          packageCraneLib.buildPackage (packageArgs // {
            cargoArtifacts = packageCraneLib.buildDepsOnly (packageArgs // {
              dummySrc = dummySrcWithVendor packageCraneLib;
            });

            desktopItems = [
              (pkgs.makeDesktopItem {
                name = "photon";
                desktopName = "Photon";
                comment = "Matrix chat and calls";
                exec = "photon %U";
                icon = "photon";
                categories = [ "Network" "InstantMessaging" "Chat" ];
                mimeTypes = [ "x-scheme-handler/matrix" ];
              })
            ];

            postInstall = ''
              # The real binary keeps the name photon (not .photon-wrapped): winit takes the
              # window's app id and class from the executable's name.
              install -Dm755 $out/bin/elementium-app $out/libexec/photon/photon
              rm $out/bin/elementium-app
              makeWrapper $out/libexec/photon/photon $out/bin/photon \
                --prefix LD_LIBRARY_PATH : ${pkgs.lib.makeLibraryPath runtimeLibs}
              install -Dm644 crates/elementium-app/assets/branding/photon-logo.png \
                $out/share/icons/hicolor/1024x1024/apps/photon.png
            '';

            meta = with pkgs.lib; {
              description = "A 3D Matrix client in Rust with native calls and screen sharing";
              license = licenses.agpl3Plus;
              platforms = platforms.linux;
              mainProgram = "photon";
            };
          });
      }
    );
}
