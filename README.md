# astro-mixamp

Linux control for the **Astro MixAmp Pro TR** (USB `9886:0038`, used with the A40 TR
headset): the settings Astro Command Center (ACC) changes on Windows, as a CLI
(`mixamp`) and a small settings app (`mixamp-settings`, "MixAmp" in the menu).

It also ships a PipeWire card profile and WirePlumber rules so the MixAmp shows up as
four clearly named devices.

## Audio devices

| PipeWire name | What it is | ALSA |
|---|---|---|
| **MixAmp Game** | game channel (default output) | `hw:N,1` playback |
| **MixAmp Voice** | voice/chat channel: point Discord etc. at this | `hw:N,0` playback |
| **MixAmp Mic** | headset mic, mono | `hw:N,0` capture |
| **MixAmp Stream Mix** | the mix sent to the stream port (game + voice + mic, set with `mixamp stream`) | `hw:N,1` capture |

The game/voice knob on the MixAmp mixes **MixAmp Game** against **MixAmp Voice** in
hardware, so send games/music to Game and chat apps to Voice. PipeWire's stock profile
(`usb-gaming-headset.conf`) has no stream-mix input and makes Voice the default output.

## Controls

```
mixamp                      # show everything
mixamp preset 2             # switch EQ preset (the EQ button on the MixAmp does the same)
mixamp eq 3 1 0 -1 2        # five band gains in dB (-7..7) for the active preset
mixamp band 3 2000 1.4      # band 3 to 2 kHz, Q 1.4 (bands 1 and 5 are shelves)
mixamp name "Footsteps"     # rename the active preset
mixamp mic 70               # mic level
mixamp sidetone 30          # hear yourself
mixamp noise-gate night     # streaming | night | home | tournament
mixamp stream game 60       # stream-port mix levels: mic | voice | game | aux
mixamp save                 # store everything in the MixAmp's flash
mixamp -v raw 6c            # raw request, frames printed to stderr
```

Every change takes effect immediately but is lost when the MixAmp loses power until you
`mixamp save` (the app's "Save to MixAmp" button). Saved settings also apply on
Windows/consoles, since they live in the MixAmp.

## What can't be done on Linux

- **Firmware updates.** The update protocol isn't reverse-engineered; use ACC on Windows.
- **Dolby Audio** has no software control here; use the Dolby button on the MixAmp.
- Anything not listed above that ACC shows. The protocol is the one Astro uses across
  ACC devices; command codes come from [eh-fifty](https://github.com/tdryer/eh-fifty)
  (MIT, A50 Gen 4) and HeadsetControl's A50 Gen 4 driver. A control the MixAmp doesn't
  implement shows as "not reported" in the app and as an error in `mixamp`.

## Protocol

HID interface 6, usage page `0xFF32` / usage `0x74`, report ID 2, 64-byte frames.
Request `02 CMD LEN PAYLOAD…`, reply `02 STATUS LEN PAYLOAD…` (status 2 = data,
0 = accepted, 1 = error with an ASCII error name). See `src/lib.rs` for each command.

## NixOS

```nix
let pkg = pkgs.callPackage "${inputs.astro-mixamp}/nix/package.nix" { }; in {
  environment.systemPackages = [ pkg ];
  services.udev.packages = [ pkg ];                       # 70-astro-mixamp.rules (uaccess)
  services.pipewire.wireplumber.configPackages = [ pkg ]; # card profile + names
}
```

Other distros: copy `packaging/70-astro-mixamp.rules` to `/etc/udev/rules.d/`, the
profile set to `/usr/share/alsa-card-profile/mixer/profile-sets/astro-mixamp.conf`, and
`packaging/51-astro-mixamp.conf` (with `@out@` replaced by `/usr`) to
`~/.config/wireplumber/wireplumber.conf.d/`.

## License

GPL-3.0-or-later.
