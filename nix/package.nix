# Nix package for astro-mixamp: the `mixamp` CLI and the `mixamp-settings` app for the
# Astro MixAmp Pro TR, plus a PipeWire card profile that exposes all four of its
# audio streams (game, voice, mic, stream mix).
#
#   nix-build -E 'with import <nixpkgs> {}; callPackage ./nix/package.nix {}'
#
# On NixOS: services.udev.packages = [ pkg ] (uaccess rule for the hidraw node) and
# services.pipewire.wireplumber.configPackages = [ pkg ] (card profile + node names).
{
  lib,
  rustPlatform,
  makeWrapper,
  fontconfig,
  libGL,
  libxkbcommon,
  wayland,
  libx11,
  libxcursor,
  libxi,
  libxrandr,
}:

rustPlatform.buildRustPackage {
  pname = "astro-mixamp";
  version = "0.1.0";

  src = lib.cleanSource ../.;
  cargoLock.lockFile = ../Cargo.lock;
  cargoBuildFlags = [ "--workspace" ];
  cargoTestFlags = [ "--workspace" ];

  nativeBuildInputs = [ makeWrapper ];

  postInstall = ''
    install -Dm644 ${../packaging/mixamp-settings.desktop} $out/share/applications/mixamp-settings.desktop
    install -Dm644 ${../packaging/mixamp-settings.svg} $out/share/icons/hicolor/scalable/apps/mixamp-settings.svg
    install -Dm644 ${../packaging/astro-mixamp-profile-set.conf} $out/share/alsa-card-profile/mixer/profile-sets/astro-mixamp.conf
    install -Dm644 ${../packaging/70-astro-mixamp.rules} $out/lib/udev/rules.d/70-astro-mixamp.rules
    install -Dm644 ${../packaging/51-astro-mixamp.conf} $out/share/wireplumber/wireplumber.conf.d/51-astro-mixamp.conf
    substituteInPlace $out/share/wireplumber/wireplumber.conf.d/51-astro-mixamp.conf --replace-fail @out@ $out
  '';

  # winit/glow dlopen() the display stack at runtime, and the theme asks fontconfig
  # (fc-match) for the desktop's UI font. The CLI needs none of this.
  postFixup = ''
    wrapProgram $out/bin/mixamp-settings \
      --prefix LD_LIBRARY_PATH : ${
        lib.makeLibraryPath [
          libGL
          libxkbcommon
          wayland
          libx11
          libxcursor
          libxi
          libxrandr
        ]
      } \
      --prefix PATH : ${lib.makeBinPath [ fontconfig ]}
  '';

  meta = {
    description = "Control the Astro MixAmp Pro TR (EQ, mic, sidetone, noise gate, stream mix) on Linux";
    license = lib.licenses.gpl3Plus;
    mainProgram = "mixamp";
    platforms = lib.platforms.linux;
  };
}
