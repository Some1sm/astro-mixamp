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
mixamp preset 2             # switch EQ preset 1-4 (also saved locally for `mixamp restore`)
mixamp restore              # re-apply the last saved EQ preset
mixamp eq 3 1 0 -1 2        # five band gains in dB (-7..7) for the active preset
mixamp band 3 2000 1.5      # band 3 to 2 kHz, width 1.5 (bands 1 and 5 are shelves)
mixamp name "Footsteps"     # rename the active preset
mixamp mic 70               # mic level
mixamp sidetone 30          # hear yourself
mixamp noise-gate night     # streaming | night | home | tournament
mixamp stream game 60       # stream-port mix levels: mic | voice | game | aux
mixamp save                 # store everything in the MixAmp's flash
mixamp -v raw ac            # raw request, frames printed to stderr
```

Every change takes effect immediately but is lost when the MixAmp loses power until you
`mixamp save` (the app's "Save to MixAmp" button). Saved settings also apply on
Windows/consoles, since they live in the MixAmp.

> **Note:** On power loss, the MixAmp firmware itself always boots into **EQ Preset 1**
> and **Dolby Audio ON**. Switching presets via `mixamp preset` or the app saves your
> choice to `$XDG_CONFIG_HOME/astro-mixamp/state.conf` so `mixamp restore` (triggered
> automatically on login and USB replug) can re-apply your preferred preset. Dolby
> state cannot be controlled over USB.

## What can't be done on Linux

- **Firmware updates.** Not implemented; use ACC on Windows.
- **Dolby** and the **game/voice balance** are the button and knob on the MixAmp. ACC's
  MixAmp code doesn't read or set them over USB.
- ACC's analog stream-port master volume and stream mute buttons aren't implemented
  (their commands weren't identified).

## Protocol

HID interface 6, usage page `0xFF32` / usage `0x74`, report ID 2, 64-byte frames.
Request `02 CMD LEN PAYLOAD…`, reply `02 STATUS LEN DATA…` (status 2 = data,
0 = accepted, 1 = error with an ASCII name such as `HID_ERROR_UNHANDLED_PACKET`), and
DATA starts with the command echoed back. The framing matches the A50 Gen 4
([eh-fifty](https://github.com/tdryer/eh-fifty)), but the MixAmp Pro TR (`9886:0038`)
has its own command numbers. They come from Astro Command Center's MixAmp code
(`AstroMixAmpProIapetus`), and every one below was checked on a real MixAmp:

| Read | Write | Setting | Notes |
|---|---|---|---|
| `A8 id` | `A2 id value` | slider 0-100 | id 8 mic, 9 sidetone; stream mix 1 mic, 3 voice, 5 game, 7 aux. Reply `id active saved` |
| `A9 p` | `A3 p g1..g5` | EQ gains of preset p (0-3) | byte = dB + 12. Reply `p, 5 active, 5 saved` |
| `B0 p b` | `AF p b bw freq` | EQ band b (1-5) | u16 LE; bw = width × 4096 (0 for the shelves), freq in Hz |
| `AE p saved` | `AD p len text 00` | preset name | |
| `AC` | `A7 p` | active preset | |
| `AA` | `A4` + 10 bytes | noise gate parameter block | ACC's four presets are in `src/lib.rs` |
| `AB` | | "EQ default mode" | read by ACC; meaning unknown, so never written |
| `03` | | firmware image header | IDs and build date |
| | `A1` | save active values to flash | |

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
