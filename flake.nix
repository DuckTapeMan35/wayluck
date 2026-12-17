{
  description = "wayluck: a Wayland compositor that leaves placement to a window manager";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    {
      self,
      nixpkgs,
    }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAll = f: nixpkgs.lib.genAttrs systems (s: f nixpkgs.legacyPackages.${s});
      # Loaded at run time (dlopen) by winit and EGL, not linked: they have
      # to be on the library path for `cargo run` to open a window.
      runtimeLibs =
        pkgs: with pkgs; [
          libGL
          libxkbcommon
          wayland
          libx11
          libxcursor
          libxi
          libxrandr
        ];
    in
    {
      packages = forAll (pkgs: {
        default = pkgs.rustPlatform.buildRustPackage {
          pname = "wayluck";
          version = "0.1.0";
          src = ./.;
          cargoLock.lockFile = ./Cargo.lock;
          nativeBuildInputs = with pkgs; [
            pkg-config
            rustPlatform.bindgenHook
            makeWrapper
          ];
          cargoLock.outputHashes = {
            "smithay-0.7.0" = "sha256-ALoZh3s+Qb08thEkWIaXY8mtE5MUtveMXYE/gT0RGfc=";
          };
          buildInputs = with pkgs; [
            libxkbcommon
            wayland
            seatd # libseat: the session
            udev # finding the GPU
            libdrm
            libgbm # buffers the monitor can show (from mesa)
            libinput
            pipewire
          ];
          meta.mainProgram = "wayluck";
          postFixup = ''
            wrapProgram $out/bin/wayluck \
              --prefix LD_LIBRARY_PATH : ${pkgs.lib.makeLibraryPath (runtimeLibs pkgs)} \
              --set-default WAYLUCK_PORTAL ${pkgs.xdg-desktop-portal-wlr}/libexec/xdg-desktop-portal-wlr \
              --prefix PATH : ${
                pkgs.lib.makeBinPath [
                  pkgs.fontconfig
                  pkgs.xwayland
                ]
              }
          '';
        };
      });
      devShells = forAll (pkgs: {
        default = pkgs.mkShell {
          packages = with pkgs; [
            cargo
            rustc
            clippy
            rustfmt
            rust-analyzer
            pkg-config
            wayland-utils
            # The tests (cargo test --features test-harness): Xwayland for
            # every session; Xvfb (in xorg-server) and xdotool for
            # tests/attackers.rs; dbus-daemon for tests/x_screen.rs.
            xwayland
            xorg-server
            xdotool
            dbus
          ];
          nativeBuildInputs = [ pkgs.rustPlatform.bindgenHook ];
          buildInputs = with pkgs; [
            libxkbcommon
            wayland
            seatd # libseat: the session
            udev # finding the GPU
            libdrm
            libgbm # buffers the monitor can show (from mesa)
            libinput
            pipewire
          ];
          LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath (runtimeLibs pkgs);
        };
      });
    };
}
