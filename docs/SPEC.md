# MRVS — Modular Retro Video Simulator

A tool that simulates old video technology (analog signals, tape, disc, early digital formats and cameras) by
chaining modules into a pipeline. It is aimed at video nerds and favours the **look** of the real thing over a
generic "retro filter". Accuracy is limited to what software filtering can do, but format modules are based on
the real format's specifications (carriers, bandwidths, subsampling, codecs). Camera modules are deliberately
approximate: they target a period's look rather than a specific device.

| | |
|---|---|
| **Frontends** | GUI (node-graph pipeline editor with preview) and CLI. The CLI runs pipelines saved from the GUI. |
| **Platforms** | Windows and Linux |
| **Audio** | A graph signal from the sources' audio outputs (§2.1) to the Video File Output's audio input (§2.5), with converters between its analog and digital forms (§1, §2.2) and a conform to another video rate for sped-up film (§2.6); unwired, passed through unchanged from the source file (kept in sync if the frame rate changes). The tape decks carry it on their linear audio track and their Hi-Fi / AFM carriers (§2.4); the PCM tracks follow (v0.4) |
| **Implementation** | See [ARCHITECTURE.md](ARCHITECTURE.md) for the stack, the signal model and references |
| **Licence** | GPL-3.0 |

## 1. Signal types

Modules connect through typed ports. A connection between incompatible ports is rejected.

| Type | What it carries |
|---|---|
| `[DIGITAL-VIDEO]` | Uncompressed frames: R'G'B' or Y'CbCr, a subsampling (4:4:4, 4:2:2, 4:2:0, 4:1:1, 4:1:0, 3:1:1), bit depth, scan (progressive / TFF / BFF), frame rate, pixel aspect ratio and colorimetry (BT.601 / BT.709). |
| `[ANALOG-VIDEO]` | A sampled analog waveform covering the full raster (active video, blanking and sync), with a line standard, a colour system and a signal form: RF, Composite, S-Video (Y/C), YPbPr or RGB. |
| `[RAW-VIDEO]` | An encoded bitstream as stored on the medium, such as DV DIF blocks or an MPEG-2 program stream. |
| `[DIGITAL-AUDIO]` | PCM audio: a sample rate (32, 44.1 or 48 kHz, or any rate from 8 to 192 kHz), mono or stereo, 8 to 24 bits. Full scale (0 dBFS) is the largest sample; nothing goes beyond it. |
| `[ANALOG-AUDIO]` | An audio waveform in volts, at a sample rate as above, with headroom above line-up for analog stages to overload into. |

**Audio alignment:** the level a converter puts digital full scale at, set on the Audio ADC and DAC: EBU R68 (the
default: line-up is 0 dBu, 0.775 V r.m.s., and −18 dBFS, so full scale is +18 dBu), SMPTE RP155 (+4 dBu is
−20 dBFS, full scale +24 dBu) or consumer (full scale 2 V r.m.s., about +8.2 dBu, as a CD or DVD player's output).
`[ANALOG-AUDIO]` a DAC made carries its alignment, and analog stages pass it on.

**Audio blocks:** audio travels in blocks, one per unit of the video it goes with (a field, or a frame for
progressive and `[DIGITAL-VIDEO]` video), so a module that takes both gets them in step. Block *k* starts at sample
round(*k* · sample rate / unit rate), which gives 29.97 fps at 48 kHz its 1602, 1601, 1602, 1601, 1602 samples
(SMPTE 272M) and never drifts. A block whose rate doesn't match its video, or a gap in the blocks, is refused.

**Line standards:** 525/59.94 and 625/50 interlaced, 240p and 288p ("15 kHz progressive", as used by game
consoles), and 720p and 1080i/p HD for component and digital paths only.

**Colour systems:** NTSC-M, NTSC-J (no setup), PAL-B/G/I/D/K, PAL-M, PAL-N and SECAM. Also the non-standard hybrids
that multi-standard VCRs, DVD players and game consoles produced: PAL-60 (PAL colour at 4.43 MHz on 525/59.94),
NTSC-4.43 (NTSC colour at 4.43 MHz on 525/59.94) and NTSC-50 (NTSC colour at 3.58 MHz on 625/50). And
monochrome: **B/W 525** (RS-170, with its 7.5 IRE setup) and **B/W 625**, the line standard's sync and levels with
no subcarrier and no burst. A format that only recorded B/W (CV-2000 #73, EIAJ-1 #74) refuses colour input unless a
"hypothetical" override is set, or reduces it to luma with a warning.

## 2. Modules

Every damage and impairment setting says, besides its one-line description, what it **looks like**, what **causes**
it in real equipment, and a **value guide**: what a few of its values look like, from mild to ruined (VHS *Head
clog* 0.01 "a snowy burst about once a minute", 0.05 "about every 10 s"). Every preset says what scenario it
recreates. The GUI shows them in the parameter's tooltip, with the guide's values as ticks under the slider (hover
for the text, click to set it); `mrvs modules [TYPE]` lists them (and `--json`); and `mrvs guide` writes them as
the impairment guide, [IMPAIRMENTS.md](IMPAIRMENTS.md), with a still of each (#142). A test requires them for the
damage settings of VHS, the DV decks, DVD, Video CD, Super Video CD, RF, the composite, S-Video and component links and the
receivers.

**Simple mode** (#142): a module can have a few *scales* with eight levels, 0 (pristine) to 7 (ruined), each
setting a group of its detailed parameters at once, its levels described in the value guides' words:

| Module | Scales |
|---|---|
| VHS | Tape condition (dropouts, their length, edge damage, tape noise); Transport (jitter, wow and flutter, head-switch skew, tension, tracking and its slant); Heads (wear, clog, crosstalk) |
| miniDV, Digital8, DVCAM, DVCPRO, DVCPRO50, DVCPRO HD | Tape condition (errors, burst length); Heads (clog, both heads) |
| DVD | Disc condition (scratches, their width, rot); Compression (bit rate, 9 down to 1.5 Mbit/s; the XP, film-disc, SP and LP presets are levels 0, 1, 3 and 6) |
| Video CD | Disc condition (scratches, their width, rot: fewer of them for the same words than on DVD, as CIRC gives way sooner) |
| Super Video CD | Disc condition (as Video CD's); Compression (bit rate, 2.6 down to 0.6 Mbit/s; FFmpeg's target, 2.04, is level 2, and the pressed, burned and two-disc presets are levels 1, 2 and 4) |
| RF | Reception (signal strength); Ghosting (ghosts, their delays and levels); Electrical noise (impulse rate and level); Modulator (over-modulation, the colour's delay and level, buzz; the VCR and console presets are levels 2 and 4) |
| Analog Video Source, DAC | Bandwidth (the bandwidth share: the standard's own, then down to a fifth of it, so SD, HD and the DAC's auto raster alike); DAC quality (with the DAC horizontal mode: bits, level error, glitches) |
| ADC, A2A (receiving RF), Analog Standards Converter | Tuner (noise figure, and drifting off tune up into the sound carrier) |
| Analog Standards Converter | Optical converter (with the optical method: phosphor decay, flicker, tube lag, spot softness, geometry) |
| Composite, S-Video | Signal quality (noise, chroma delay); Bandwidth (luma, and the colour's and on I/Q axes Q's when the node encodes; levels 1 and 2 are the PAL and NTSC broadcast encoders) |
| YPbPr, RGB | Link quality (cable length, noise); Bandwidth (the link bandwidth, a share of the standard's, so a level means the same on SD and HD) |

A new node sits on a level (the defaults are one); a node shows the level its values match, or *Custom*. The GUI
has a Simple/Detailed switch on each node with scales (the default under View → Simple Mode): Simple shows the
node's key modes (tape speed, deck, generations; a converter's method) and each scale as eight buttons, a level's description on hover; choosing one
is one undo step. On the command line `--set NODE.SCALE=LEVEL` (a number or the level's name) sets it, in order
with the other `--set`s; `mrvs modules` and the impairment guide list the scales. Pipeline files keep only the
detailed parameters: they, renders and their reproducibility are unchanged.

### 2.1 Input

Any video file FFmpeg can decode is a valid input.

**Digital Video Source → `[DIGITAL-VIDEO]`**
- Format: RGB 8-bit, or Y'CbCr 4:4:4 (the presets' default), 4:2:2, 4:1:1, 4:2:0 or 4:1:0, with real chroma filtering.
- Scaling: Nearest, Bilinear, Bicubic or Lanczos. Frame-rate conversion: drop/duplicate, blend, per-field (2:3 pulldown from film rates), or **speed** (every frame kept and played at the new rate, as PAL's 24 → 25 speed-up of film: 4% fast; a render range is then in the output's time). Interlacing: TFF or BFF, with an adjustable anti-flicker filter.
- Colorimetry follows the raster (BT.601 for SD, BT.709 for HD) unless set; the conversion is matrix only, as broadcast up/down converters did.
- Aspect ratio:
  - The input's aspect comes from the file, or is forced to 4:3 or 16:9.
  - The output is 4:3 or 16:9; SD 16:9 is anamorphic. HD defaults to 16:9 and SD to 4:3.
  - When they differ, the picture is padded (letterbox or pillarbox), cropped (with a pan), fitted at 14:9 (half way), or stretched.
  - SD pixel aspect follows the ITU convention (a 704-sample picture in the 720-sample line: 10:11 and 40:33 at 480 lines, 12:11 and 16:11 at 576) or the MPEG one (all 720 samples: 8:9, 32:27, 16:15, 64:45).
- Every option defaults to keeping the file as it is: raster, rate, format and aspect pass through until set.
- Presets (720×480 carries a 704×480 active image under the ITU convention):

| Resolution | Rates |
|---|---|
| 720×480 | 59.94i, 59.94p |
| 720×576 | 50i, 50p |
| 1280×720 | 50p, 59.94p |
| 1920×1080 | 23.976p, 25p, 29.97p, 50i, 50p, 59.94i, 59.94p |

**Audio output** (both file sources): `[DIGITAL-AUDIO]` from the Digital Video Source; `[ANALOG-AUDIO]` from the
Analog Video Source, a player's line output (below)
- The file's audio, in a block for each frame (digital source) or field (analog source), numbered as the video is, so
  a ranged render's audio is that part of the whole render's. Sample 0 is the video's first frame, as the passthrough
  times it: audio before it is dropped, a late start is preceded by silence.
- **Stream:** the main audio stream, or the file's 1st, 2nd, … **Channels:** stereo or mono (left and right mixed);
  surround is folded down (ITU-R BS.775: centre and surrounds at −3 dB, LFE left out). **Rate:** 48 kHz (default),
  44.1 or 32 kHz, or the file's.
- 16- and 24-bit PCM at the working rate come through bit for bit; anything converted is rounded to 24 bits (16 for
  16-bit sources).
- With **speed** rate conversion the audio keeps the source's timing (a block per source frame, at the source's rate),
  so it no longer goes with the video until it is conformed (the Audio Conform, §2.6).
- Decoded only when the output is connected. A file without audio gives silence, with a notice.
- The **Analog Video Source**'s audio is in volts, as an Audio DAC (§2.2) at its own **Alignment** setting (*Audio*
  group) would make it from the file's samples: **Consumer** by default (full scale 2 V r.m.s., as a CD or DVD
  player's output, the level a consumer deck's linear track expects), or EBU R68 or SMPTE RP155. It carries the
  alignment, as the Audio DAC's output does. Wire it into a deck's audio input, an Audio ADC, or a video ADC's audio
  input; an old graph wiring it into a `[DIGITAL-AUDIO]` input is refused, with that hint (#201).

**Analog Video Source → `[ANALOG-VIDEO]`** (YPbPr or RGB)
- Outputs a complete signal: active video, blanking and sync, field by field.
- Rasters: 480i (525/59.94), 576i (625/50), 240p and 288p (262 and 312 lines by default; 250–270 and 300–320 can be
  set), 720p50/59.94, 1080i50/59.94 and 1080p23.976/25/29.97/50/59.94. 480p and 576p aren't offered yet. There is one
  preset per raster, plus 240p and 288p console presets (RGB, DAC, 320 pixels at 6.71 MHz).
- Sync is embedded (bi-level on SD, tri-level on HD), on green (RGB only), on a separate composite-sync channel
  (RGBS), or on separate H and V channels (RGBHV: an H pulse on every line, the vertical interval too, and one V pulse
  over each field's broad pulses). HD tri-level sync is on all three components, as SMPTE 274M/296M specify.
- The sample rate is a multiple of 13.5 MHz (SD) or the HD clock: ×4 for SD (54 MHz) and ×2 for HD by default.
  A bandwidth needs a sample rate of at least four times its value; a higher one is refused with that advice.
- There is no fixed horizontal pixel count. Horizontal detail is set in one of two ways:
  - **Pure analog:** set the bandwidth in MHz per channel (Y/Pb/Pr or R/G/B), as if the source had never been
    digital. The defaults are 5.5 MHz luma and 2.75 MHz colour difference on SD; 30 and 15 MHz on HD (60 and 30 for
    1080p50/60). R, G and B each get the luma figure. The *bandwidth share* (100 %: the standard's) narrows every
    channel to that share of the standard's figure, so one setting softens SD and HD alike; a channel set narrower
    keeps its own.
  - **DAC:** set a digital width and a dot clock in MHz, as a game console or computer would output it. Each pixel is
    held for one dot period and then filtered at the analog bandwidth, so with enough bandwidth the individual pixels
    stay visible. The dot-clock presets are 256 px at 5.37 MHz, 320 at 6.71, 384 at 8.0, 512 at 10.74, 640 at 12.27
    (square pixels on 525), 720 at 13.5, and the HD raster's own width and clock; or a custom width and clock. The
    picture height (default: every active line) is centred in the active lines, and the picture can be moved
    sideways. A picture a little wider than the active line is cut off by blanking, as real encoders did; one longer
    than the line minus its sync is refused.
  - The filter is Gaussian (no ringing) or sharp (a steep reconstruction filter that rings on edges).
- **DAC non-idealities** (optional): quantisation to a number of bits, a level (reference) error, and glitch impulses
  at code transitions that grow with the number of bits that toggle.
- **Aspect:** the picture is 4:3 or 16:9 on SD (16:9 is anamorphic) and always 16:9 on HD. In pure analog mode a 4:3
  picture covers the ITU 52.148 µs on SD and the whole active line on HD. A source with another shape is padded,
  cropped (with a pan), fitted at 14:9 or stretched, as in the digital source. In DAC mode the source fills the DAC's
  pixels by default (1:1 when the sizes match); a fit option places it on the nominal picture instead.
- The source file's scan, aspect and colorimetry can be overridden, and the scaling, rate conversion and anti-flicker
  options are the digital source's. The picture is matrixed to BT.601 on SD and BT.709 on HD.
- The aspect isn't flagged in the signal yet (WSS/CGMS waits for the VBI generator, #56).
- **Black and white** (also on the DAC): off (colour, the default), or luma only, with Pb = Pr = 0 (or R = G = B).
  The B/W picture's response to colour can be:
  - **luma:** BT.601/BT.709 Y′, a colour signal with its colour taken away;
  - **orthochromatic:** blind to red, as early pickup tubes and film were, so reds go dark and blues light;
  - **panchromatic:** all colours, with more blue and less green than the eye;
  - **custom:** weights on red, green and blue.

  The spectral responses weigh the scene's linear light (the BT.709 transfer undone, weighted, and redone); their
  values are approximate. The signal stays component: a B/W system on the encoder makes it a burst-less composite,
  S-Video or RF signal.

### 2.2 Signal modules

| Signal | Standards | Raster | Settings |
|---|---|---|---|
| RF | NTSC, PAL, SECAM, B/W on systems M, N, B, G, I, D/K and L (positive modulation) | SD / 15 kHz | Signal strength (snow), sound carrier, modulator quality (over-modulation, chroma delay, sound buzz), ghosting (multipath), interference (co-channel, adjacent channel, impulse), level change; at the receiver fine tuning, detector, AGC and its range (sensitivity), overload and selectivity |
| Composite | NTSC, PAL, SECAM, B/W | SD / 15 kHz | Luma and chroma bandwidth, chroma gain and phase, noise, sync and level errors |
| S-Video | NTSC, PAL, SECAM, B/W | SD / 15 kHz | Same as composite, without Y/C crosstalk |
| YPbPr | — | SD and HD | Levels (N10, Betacam, MII), sync, bandwidth, delay (skew) and gain per channel, cable loss, noise |
| RGB | — | SD and HD | 700 mV; sync (embedded, sync-on-green, RGBS or RGBHV), bandwidth, delay (skew) and gain per channel, cable loss, noise |

**RF** (`signal.rf`, `[ANALOG-VIDEO]` → `[ANALOG-VIDEO]`)
- A composite or S-Video input is **modulated** onto a vision carrier, as a transmitter or a VCR's or console's RF
  modulator did. The signal is the carrier's complex envelope, in volts at a 75 Ω receiver input.
  - **System:** M (525 lines), N, B, G, I, D/K or L (625), per ITU-R BT.1701-1. It sets the sidebands (the main one
    4.2–6 MHz wide, the vestige 0.75 or 1.25 MHz), the sound carrier (4.5–6.5 MHz above the vision carrier, 10 or
    13 dB below it) and the modulation: negative (sync tip 100%, blanking 75%, peak white 12.5%; I 76% and 20%) or,
    on L, positive (sync 5%, blanking 30%, white 100%). Auto picks M on 525 lines, N for PAL-N, D/K for SECAM and G
    for PAL and B/W 625. On B/W the modulator's chroma delay and level have nothing to act on.
  - **Signal strength** in dBµV, the peak envelope at the receiver: about 70 is a clean picture, 50 shows snow, 30
    is deep in it. The snow comes from the receiver's noise figure.
  - **Sound carrier:** on or off, with a level against the system's. Its modulation shows only where it reaches the
    picture (tuned high, an envelope detector): programme-like noise (FM, or AM on L) and **buzz**, the picture
    leaking into a cheap modulator's sound (each line's level deviates the carrier).
  - **Programme sound** (#102): `[ANALOG-AUDIO]` wired to the optional `audio` input (after `interferer`, so
    saved graphs keep their port numbers) goes on the sound carrier: mono (the channels' mean), a 15 kHz low-pass,
    pre-emphasis (75 µs on M and N, 50 µs on the others), scaled so the permitted maximum level (+9 dBu, a
    low-frequency sine) reaches the system's peak deviation (±25 kHz on M, ±50 kHz on the others) with a soft
    limiter just above it; on L, AM to 80% depth with no emphasis. The FM phase runs on across fields. Each field
    waits for the audio a little past its end (the next block). The audio's blocks must come at the field rate.
    Unwired, the output is as before. An RF input refuses audio (it already carries its sound).
  - **Stereo sound** (#102): *auto* (default) sends stereo audio as the system's usual multiplex and mono audio as
    mono (above); or *mono*, *BTSC*, *EIAJ*, *A2* or *NICAM*. **BTSC** (M): (L+R)/2 as mono, a pilot at fH (5 kHz) and
    (L−R)/2 dbx-TV companded, DSB-SC at 2 fH (50 kHz peak). **EIAJ** (M, Japan's FM-FM): (L+R)/2 as mono, an FM
    subcarrier at 2 fH (20 kHz, itself ±10 kHz) carrying (L−R)/2 with 75 µs, and a control carrier at 3.5 fH
    (2 kHz) AM'd 60% at 982.5 Hz (stereo) or 922.5 Hz (dual). **A2** (B, G, D/K): (L+R)/2 on the first carrier and
    R on a second 15.5 fH (242.2 kHz) above it and 7 dB under it, with its own FM, 50 µs and a 3.5 fH pilot (2.5 kHz)
    AM'd 50% at fH/133 (117.5 Hz, stereo) or fH/57 (274.1 Hz, dual). Subcarriers and pilots are locked to the
    lines. **Dual sound** sends the left channel as the first language and the right as the second (EIAJ: the
    first as mono, the second on the subcarrier; A2: one on each carrier; NICAM: the first as the FM carrier's
    mono, both on NICAM); auto picks EIAJ for it on M. **NICAM 728** (auto on I and L; also B, G and D/K): the FM
    (or L's AM) carrier keeps (L+R)/2 (or the first language), and a carrier of its own, 6.552 MHz above vision on
    I and 5.85 MHz on the others and 20 dB under peak vision, carries both channels digitally: 32 kHz, 15 kHz
    band-limited, J.17 pre-emphasis, 14 bits companded to 10 in blocks of 32 (`dsp::nicam`), in 728-bit frames a
    millisecond (the alignment word, control bits for stereo or dual mono, 64 samples each with a parity bit over
    its 6 MSBs that also carries its block's scale factor by majority, interleaved 44 × 16 and scrambled by
    x⁹ + x⁴ + 1), DQPSK at 364 kbaud shaped root-raised-cosine (100% roll-off on I, 40% on the others). Dual mono
    alternates frames, each language's 64 samples a pair of frames. It needs a
    sample rate above about 14 MHz on I (12.2 MHz on the others); below it auto sends mono (and a receiver's auto
    decoder decodes none). BTSC's second language (SAP) is not in;
    other systems' multiplexes are refused.
  - **Modulator quality:** video gain (above 0 dB the whites over-modulate and run out of carrier: crushed whites),
    chroma delay (±300 ns) and chroma level. **Presets:** broadcast transmitter, VCR RF out, console or computer RF
    modulator (approximate values); rabbit ears in town (46 dBµV, two ghosts), fringe area (33 dBµV), busy road
    (ignition impulses), hair dryer next door (appliance impulses).
- **On the way** (also for an RF input):
  - **Ghosting:** up to four echoes (multipath), each with a delay (−5 µs, a pre-ghost, to 40 µs), a level and a
    carrier phase (0° a positive ghost, 180° a negative one, ±90° an edge-like one).
  - **Interference:** another station, wired to a second `interferer` input (its own `signal.rf` sets its picture
    and strength): on the same channel (co-channel: venetian blinds at the carrier offset, 1 kHz by default, and
    its picture faintly), or the channel above (its vision carrier) or below (its sound carrier). Its timing can
    run late, so an unsynchronised station's sync and blanking cross the picture.
  - **Impulse noise:** a rate and level, from ignition (random clicks) or an appliance (bands near the mains peaks).
  - **Level change** (gain or loss), last: a splitter, a cable, an amplifier.
- Component inputs are refused (encode them first). RF goes on to a **receiver** in A2A or the ADC (below), whose
  sound comes out of their audio outputs. The sound travels inside the RF, so ghosts, other stations, impulses
  and the receiver's noise reach it as they reach the picture.
- The pattern source makes RF directly, as composite through `signal.rf`'s defaults.

**Composite and S-Video** (`[ANALOG-VIDEO]` → `[ANALOG-VIDEO]`)
- A YPbPr or RGB input is **encoded** as real encoders did it:
  - U/V filtered equiband (1.3 MHz by default), or NTSC's I and Q at 1.3 and 0.5 MHz;
  - quadrature modulation on the exact, continuous subcarrier;
  - PAL's line-by-line V switch and ±135° swinging burst, NTSC's 180° burst;
  - 7.5 IRE setup on NTSC-M and PAL-M (switchable);
  - an optional luma low-pass, and an optional notch at the subcarrier before chroma is added (cheap encoders rarely
    notched).
- **SECAM** (625 lines) is encoded per BT.470/BT.1700: D'R and D'B on alternate lines, each low-passed and given the
  low-frequency pre-emphasis, then frequency-modulated around 4.406 25 MHz (D'R, 280 kHz deviation) and 4.25 MHz
  (D'B, 230 kHz), limited to 3.900–4.756 MHz. The subcarrier's phase follows the standard's 0°, 0°, 180° line pattern,
  inverted every field, and the bell ("anti-cloche") pre-emphasis around 4.286 MHz sets its amplitude: smallest at 4.286 MHz,
  growing with saturation. It runs from 5.6 µs after 0H, so the back porch carries the rest frequency for horizontal
  identification. **Settings:** deviation (50–150% of nominal), bell Q (16) and the vertical identification
  ("bottle") lines 7–15 and 320–328, where D'R lines ramp up to 4.756 MHz and D'B lines down to 3.900 MHz. There is no
  burst and no setup, and U/V only.
- **B/W** (B/W 525 or B/W 625): luma (Y′, with RS-170's 7.5 IRE setup on 525 lines), blanking and sync, with no
  burst and no chroma; S-Video's C is silent. A colour input is reduced to its luma. The chroma settings (axes,
  bandwidths, the luma notch) and the chroma errors have nothing to act on; the level, sync and noise errors apply.
- A composite or S-Video input gets the **link errors** only, as a proc amp or a long cable would. S-Video can be
  summed into composite. **S-Video from composite** goes through a Y/C separator first, as a comb-filter box or a
  VCR's S-Video output did: notch, 1H comb, 2H comb (the default), 3D motion-adaptive comb, or on PAL ld-decode's
  Transform PAL in 2D or 3D (with its similarity threshold; elsewhere it is the 2H or 3D comb). SECAM is split with a
  band split around its subcarrier, whatever the choice. B/W is all Y, with C silent.
- **Errors:** video level, black level, chroma level, chroma phase (hue on NTSC; on PAL a saturation loss, or
  Hanover bars on a simple decoder), chroma/luma delay (colour bleeding to one side of edges; the hue stays), burst
  level, sync level and noise (unweighted SNR in the video band). On SECAM, a chroma phase error leaves the colour
  alone (it is in the FM subcarrier's frequency), a chroma/luma delay moves the whole subcarrier, and burst level does
  nothing.
- **Presets:** consumer (equiband 1.3 MHz), NTSC broadcast (I/Q, 4.2 MHz luma, notch), PAL broadcast (5.0 MHz luma,
  notch) and budget (0.6 MHz chroma, 3 MHz luma).
- The sample rate is kept from the input. It must be at least four times the top of the chroma band (×2, 27 MHz, is
  enough), SECAM's band included (up to 4.756 MHz plus at most 0.5 MHz of chroma bandwidth).

**YPbPr and RGB** (`[ANALOG-VIDEO]` → `[ANALOG-VIDEO]`)
- A YPbPr or RGB input is **converted** to the module's form, levels and sync where they differ: Y'PbPr ↔ R'G'B' with
  BT.601 on SD and BT.709 on HD; sync rewritten for the chosen type. Without a change, the waveform is used as it is
  (and with no errors either, passed through untouched).
- **Levels** (YPbPr): SMPTE/EBU N10 (700 mV Y, ±350 mV Pb/Pr, 300 mV sync), and on 525 lines Betacam US (7.5 IRE
  setup, ±466.7 mV), Betacam Japan (no setup, ±504.5 mV) and MII US (7.5% setup, ±323.75 mV). On 625 lines and HD,
  Betacam and MII used N10, so those are refused there. RGB is always 700 mV.
- **Sync:** as the input, embedded (on Y, or on R, G and B; bi-level on SD, tri-level on HD), sync on green (RGB
  only), separate composite sync (RGBS) or separate H and V (RGBHV).
- **Per channel** (Y/Pb/Pr or R/G/B): a −3 dB bandwidth (Gaussian or sharp), a delay (the difference between channels
  is skew: colour fringes on one side of edges) and a gain. They act on the whole channel, its sync too, as an
  amplifier would.
- **Link bandwidth:** every channel's bandwidth as a share of the standard's (Y 5.5 MHz on SD, 30 MHz on HD, 60 MHz
  on 1080p50/60; Pb and Pr half that), so the same setting softens SD and HD alike; 100 % leaves it as it comes. A
  channel's own bandwidth, where narrower, applies instead.
- **Cable:** RG-6, RG-59 or a thin consumer RCA lead, with a length. Coax skin-effect loss grows as √f (about 0.65,
  0.95 and 2 dB per 100 m at 1 MHz), with its matching phase: edges soften and leave a slow tail. The step's 50% point
  stays where it was. It acts on every channel, the sync channels too.
- **Noise:** unweighted SNR of each video channel against black-to-white, over 5.75 MHz on SD and 30 MHz on HD.
- **Presets:** 100 m of RG-59; Betacam SP playback (4.1 MHz Y, 1.5 MHz Pb/Pr; YPbPr).
- Composite and S-Video inputs are refused: they need a decoder (A2A). Bandwidths above a quarter of the sample rate
  are refused, as everywhere.

**Converters**
- **A2A** (`convert.a2a`, `[ANALOG-VIDEO]` → `[ANALOG-VIDEO]`): converts between any two signal forms, for example RGB → Composite PAL. It works like a real encoder, decoder or comb-filter box, and adds no errors (the signal modules do that):
  - component → component: form, levels and sync (as `signal.ypbpr` / `signal.rgb` without their errors);
  - component → composite or S-Video: the encoder, with its settings (system, U/V or I/Q, bandwidths, luma filter and notch, setup);
  - composite → S-Video: the Y/C separator; S-Video → composite: Y + C;
  - composite or S-Video → component: the decoder, with the decoder settings below (shared with the ADC), then the chosen levels and sync;
  - composite or S-Video → another colour system on the same lines (for example NTSC-M → PAL-M): decoded and encoded again, a transcoder. Another line count needs the Analog Standards Converter (below).
  - SECAM works both ways, so PAL ↔ SECAM transcodes too. The decoder and the 3D separators hold a few fields back and send them at the end.
  - RF → anything: the receiver first, as a TV's tuner and IF did, then as from composite. A2A doesn't make RF (that's `signal.rf`). **Receiver settings** (shared with the ADC): the RF system its IF is built for (auto; another one than the transmitter's leaves its sound carrier outside the trap), fine tuning (±2 MHz: tuned low the carrier climbs the Nyquist slope and colour fades, tuned high the sound carrier comes in as a fine pattern), the detector (synchronous, or envelope, with quadrature distortion on edges and the 920 kHz sound–chroma beat when tuned high), the AGC time constant (20 ms), the sensitivity (−20 dBµV: the weakest signal the AGC can still bring up to full level; below it the AGC runs out of gain and sync, picture and burst fall dB for dB, following the AGC's time constant, while the SNR stays the noise figure's, so the picture goes dim and flat and the colour killer's level test fires as well as its noise test; the default leaves practically every signal its level), the noise figure (6 dB), the tuner's overload point (95 dBµV: near it the sync tips compress, the picture loses contrast and a strong signal cross-modulates) and the IF's selectivity (50 dB: how far it holds down the neighbouring channels). **Receiver presets** (A2A and the ADC; approximate, the tuning left alone): 1970s portable (sensitivity 55 dBµV, noise figure 10 dB, envelope detector, overload 85 dBµV, selectivity 35 dB), ordinary 1980s set (45, 7, envelope, 90, 45) and good 1990s set (30, 5, synchronous, 100, 60, quasi-split sound, auto stereo decoder). **Received sound** (#102, A2A's `audio` output;
the ADC's when its audio input is unwired; a block per field, a field or two behind the video): the **sound
detector** is intercarrier (default: the beat of the vision and sound carriers in the envelope of an IF with no
sound trap and the sound on a shelf 20 dB down, so the vision carrier's amplitude and phase modulation reach the
sound as buzz: louder with bright captions, off tune, and very loud when white over-modulates) or quasi-split
(against the vision carrier filtered to ±50 kHz and limited: buzz 30 dB and more lower). System L's AM sound has
its own channel, tuned with the set, and an envelope detector. Then a channel filter (±130 kHz, 100 dB down from
200 kHz) at about 500 kHz, a limiter and a phase-difference discriminator (its threshold and clicks come of
themselves, at about 15 dBµV quasi-split and 25 dBµV intercarrier, where the vision carrier sinks into the noise),
the audio rate (**sound rate**: 48, 44.1 or 32 kHz), a 15 kHz low-pass and de-emphasis. Above threshold the SNR
(the permitted maximum's sine against the noise, unweighted) is 3·Δf²·C / (2·N₀·∫f²·|D(f)|² df) over the audio
band, D the de-emphasis: 85 dB at 60 dBµV on M with a 6 dB noise figure, a dB per dB below. The **stereo
decoder** is none (default: a mono set, mono output; a stereo broadcast plays as (L+R)/2, with a faint pilot on
BTSC), *auto* (the system's: BTSC on M, A2 on B, G and D/K, NICAM on I and L, mono on N) or BTSC, EIAJ, A2 or
NICAM; with one the output is stereo. It switches on what the broadcast signals, re-decided each field: BTSC's pilot (averaged over
20 ms; stereo above 65% of its level, mono below 35%), EIAJ's and A2's ident tones on their pilots (averaged over
0.1 s; a tone 20% deep picks stereo or dual). In mono the channels are both the mono sound. BTSC's pilot is
cancelled before the difference is taken off at twice its phase, then dbx-TV expanded; EIAJ's subcarrier is
filtered (±12 kHz) and FM-detected, the mono held back to match; A2's carriers each have a ±80 kHz channel.
Separation is about 40 dB (EIAJ), 45 dB (BTSC) and 55 dB (A2). **Dual sound** output: I (the first language) on
both channels, II, or I left and II right. The 1990s preset has the auto decoder. **NICAM** is taken off the
intercarrier's envelope (its shelf widened over the NICAM carrier) or, quasi-split and on L, the received signal,
through the matched root-raised-cosine filter read at the transmitter's symbol instants (ideal clock recovery)
and differentially detected (no carrier recovery needed). A sample whose parity fails is concealed (the mean of
its neighbours, or the last); errors in the 4 unprotected LSBs, and double errors, pass as clicks. The set plays
NICAM once it has seen two good alignment words and 32 frames (it loses the lock after 4 bad ones), takes the mode once 4 frames agree on it, and falls
back to the FM (AM) carrier's mono while more than 1% of the last 32 frames' samples fail their parity, coming
back below 0.2%. On I with a 6 dB noise figure it is error-free down to about 33 dBµV quasi-split (34 intercarrier),
clicks below that and falls back at about 28.5 (31.5): some 14 dB above the FM threshold.
- **Analog Standards Converter** (`convert.standards_converter`, `[ANALOG-VIDEO]` → `[ANALOG-VIDEO]`): converts between NTSC, PAL and SECAM, as a broadcaster's or dubbing house's converter did. It is built from the other converters and #18's methods rather than duplicating them.
  - **Target system:** any colour system, or auto, which picks the other line standard (PAL from 525 lines, NTSC-M from 625; B/W 525 ↔ B/W 625).
  - **Colour transcoding** (the target is on the input's lines: PAL ↔ SECAM, NTSC-M ↔ PAL-M, PAL ↔ PAL-N): decoded and encoded again, as A2A does, with no temporal change. Every field keeps its index, timing and dropouts. The losses are the decode's and the re-encode's: the chroma bandwidth, cross-colour baked in by the first decode, and SECAM's line-sequential colour. PAL → SECAM → PAL loses about 7 dB of chroma at 0.75 MHz.
  - **Standards conversion** (525/59.94 ↔ 625/50): the input is received (RF), decoded with the decoder settings and digitised (13.5 MHz, 720 × 480 or 576) into a field store of 8 or 10 bits. It is converted with the Standards Converter's methods and vertical interpolation (§2.6: drop/repeat, field blend, motion-compensated) and rendered on the target's lines. Then it is encoded with the encoder settings. The output has new sync from the converter's own reference, so the input's timing errors and dropouts don't come through. Its fields count from 0 at the target rate (in a ranged run, from the range's first frame at that rate, as the DAC's do), and the running time is kept (about 6/5 or 5/6 as many fields).
  - **Output:** composite (the default), S-Video or component (YPbPr or RGB, with levels and sync as A2A's). A component output takes the target system's lines.
  - **Audio** (#199): an optional `[ANALOG-AUDIO]` input, cut at the input's field rate, and an `audio` output. When transcoding colour, the blocks pass through untouched. When converting standards, they are re-cut at the same speed into a block per output field, numbered as the fields are (the sample rate, layout and samples stay the same). Every method takes each output field from the source at that field's own time, so the audio needs no delay. The last block is padded with silence to the end of the last field. Wiring the audio output with the input left unwired is refused.
  - **Optical method** (the 1960s: a camera on the target standard pointed at a monitor on the source's). Its tube integrates the monitor's fields (field blend), then:
    - **Geometry:** the monitor's and the lens's barrel distortion, with the camera framed on the monitor's width. The middle of each side stays, and the corners move in by the geometry setting (3% of the half-diagonal; negative is pincushion) and go dark.
    - **Softness:** a round Gaussian spot for the CRT and the lens, −3 dB at the optical bandwidth across (2.5 MHz).
    - **Beat flicker:** the camera stores each line's light over its own field, and the monitor refreshes that line once per input field with a decaying phosphor (10 ms). How much light a line gets depends on where the refresh falls in the camera's window. That drifts at the difference of the rates (about 10 Hz), so the picture pulses about ±12% over six fields, and a bar edge crosses it when the refresh gap comes into view. Flicker (100%) scales it.
    - **Lag:** the camera tube keeps part of the last field (30%), so moving things smear.

    These settings do nothing for the other methods or for a transcode (on the same lines there is nothing to film).
  - **Presets:**
    - 1960s optical converter (optical, 2-line, 10-bit);
    - early field drop/repeat converter (8-bit);
    - 1970s electronic field-store converter (field blend, 2-line, 8-bit: the double image on motion);
    - late-1990s motion-compensated converter (6-line, 10-bit).
  - Refused: HD and 240p/288p inputs to another line standard (a transcode on their own lines works).
- **ADC** (`convert.adc`, `[ANALOG-VIDEO]` → `[DIGITAL-VIDEO]` Y'CbCr 4:4:4): samples the signal on a line-locked clock, as a digitiser does.
  - **Sample rate:** 13.5 MHz (720 active samples, the SD default), 4×fsc (768 active on NTSC, 948 on PAL; the pixel aspect ratio follows the clock), or a custom clock (the width follows it). HD samples at its own clock (74.25 MHz, or 148.5 for 1080p50/60).
  - **Area:** the digital active line (720), its nominal 704, or the full raster with blanking and sync (sync and anything below black clip at the lowest code). 525 lines keep 480 rows (lines 23–262 and 285–524, as DV and DVD) or all 486.
  - **Anti-alias filter:** on or off, with a strength: 1 cuts at half the sample rate, lower opens it up to twice that; off, detail above half the sample rate folds back.
  - **Quantisation:** 8 or 10 bits, limited range. A back-porch clamp (on by default) takes out DC shifts; an AGC sets each field's gain from its sync depth.
  - Composite and S-Video are decoded first, with the decoder settings: a Y/C separation choice of notch, 1H comb, 2H comb, 3D adaptive, and for PAL (and PAL-M and PAL-N) also Transform PAL 2D or 3D with its threshold; PAL decodes simple or with a delay line. SECAM has its own FM decoder (below). The decoder's other settings: U/V or I/Q demodulation and its bandwidths, setup, burst PLL bandwidth (hue drift on unstable sources), ACC, the colour killer, H-PLL time constant (flagging and bending after a head switch) and the vertical integrator. The combs take their lines from the colour system; PAL-60, NTSC-4.43 and NTSC-50 have none to cancel against and get the notch, as on real multi-standard sets. **Colour killer:** colour goes off when the burst is too weak (below a level, 20% of nominal by default) or too noisy (below a burst SNR, 10 dB by default), as real decoders did, and comes back only above both by the hysteresis (25%, about 2 dB), so it doesn't flicker. Its detector is synchronous: the burst in phase with the decoder's reference is the level, and what changes in the burst's amplitude from line to line the noise, so a phase error (a VCR's head switch, or a colour-under deck's hue jitter, which streaks the colour but leaves it on) doesn't count as noise. A weak RF signal keeps its burst level through the receiver's AGC but drowns it in snow, so with the defaults its colour goes cleanly below about 30 dBµV instead of turning into chroma noise. Below the receiver's sensitivity the burst shrinks as well, so the level test takes the colour too (40 dBµV on a 60 dBµV receiver leaves 10% of the burst). The noise test is NTSC and PAL only: SECAM keeps colour (and its FM sparkles) until its line identification fails or the porch's subcarrier falls below the level. B/W is decoded as a B/W monitor (or a colour set that switches its trap out) does: sync and the porch clamp, the whole signal as luma, and no chroma at all (Pb = Pr = 0). Other component signals (RGB, separate sync, Betacam or MII levels) are converted to YPbPr first.
  - **SECAM decoding:** the chroma band goes through the cloche (the bell's inverse) and an FM demodulator, which limits (the chroma level doesn't matter) and ignores phase (a hue error does nothing). Then come the low-frequency de-emphasis, the chroma low-pass and a 1H delay line: every line takes the other colour difference from the line before. That halves vertical colour resolution and puts one line of mixed colour on a horizontal colour edge. Luma goes through a trap around the subcarrier. **Settings:** the line identification (horizontal, from the back porch's rest frequency; vertical, from the identification lines, without which there is no colour; or a switch locked the wrong way, which swaps D'R and D'B and turns every colour wrong, white included) and the cloche Q (16). The colour killer acts on the back porch's subcarrier. **The look:** below about 24 dB SNR, noise makes FM clicks, sparkles of wrong colour that multiply fast as the signal weakens. Composite luma detail inside the chroma band (3.3–5.4 MHz) comes out as coloured streaks, the "fire". A big step between saturated colours is clipped at the deviation limits and arrives slowly. 4fsc sampling on SECAM uses PAL's clock (17.73 MHz), and on B/W NTSC-M's (525) or PAL's (625).
  - RF is received first, with the receiver settings (as A2A).
  - Fields are woven into frames (480i bottom field first, 576i and 1080i top field first).
  - **Audio** (#201): an optional `[ANALOG-AUDIO]` input, a block per field, and a `[DIGITAL-AUDIO]` output, as a
    capture card digitises the line audio with the picture. It is the Audio ADC's conversion with its own *Audio*
    settings: bits (16, 20 or 24, default 16), dither (on by default) and alignment (default EBU R68). The output keeps
    the input's clock, a block per field (the Video File Output joins them into frames). Wiring the audio output with
    the input left unwired is refused.
- **DAC** (`convert.dac`, `[DIGITAL-VIDEO]` → `[ANALOG-VIDEO]`): renders frames as YPbPr, RGB, composite or S-Video, with the same options as the Analog Video Source (raster, sample rate, sync, pure analog or a DAC's pixels at a dot clock, bandwidths, aspect and fit, scaling and rate conversion) and, for composite and S-Video, the encoder's settings. An `auto` raster follows the input: SD at 25/50 Hz is 576i, at 29.97/59.94 Hz 480i, and 720 and 1080 rows are HD at the input's rate and scan. For RF, `signal.rf` modulates its output.
  - **Audio** (#201): an optional `[DIGITAL-AUDIO]` input, cut at the frame rate or a whole multiple of it, and an
    `[ANALOG-AUDIO]` output, as a player's line output: the Audio DAC's conversion at the *Audio* alignment (default
    EBU R68), its output tagged with it. The audio is re-cut into a block per output field, numbered as the fields are
    (a ranged render's from the range's first field), and the last block is padded with silence to the end of the last
    field. Wiring the audio output with the input left unwired is refused.
- **Audio ADC** (`convert.audio_adc`, `[ANALOG-AUDIO]` → `[DIGITAL-AUDIO]`): an ideal converter at the same sample
  rate, at the **alignment** set (above): at EBU R68, 0 dBu becomes −18 dBFS and anything above +18 dBu clips at
  full scale. Samples are quantised to 16, 20 or 24 bits, with triangular (TPDF) dither of ±1 step (on by default)
  or none. A period converter's own faults are added on top of it (v0.4).
- **Audio DAC** (`convert.audio_dac`, `[DIGITAL-AUDIO]` → `[ANALOG-AUDIO]`): the inverse, ideal, at the alignment
  set: at EBU R68 −18 dBFS becomes 0 dBu. Its output carries the alignment, so a consumer deck downstream (VHS,
  S-VHS, Betamax, ED Beta, 8mm; not U-matic) fed at EBU R68 or SMPTE RP155 with its ALC off (#203) shows a notice:
  a file mastered near 0 dBFS reaches it 12 dB or more (plus the record level) over its linear track's maximum
  output level, and clips. With the ALC on, the deck turns it down instead: no notice. Consumer alignment feeds
  such a deck within a few dB of it.
- **TBC / Frame Sync** (`utility.tbc`, `[ANALOG-VIDEO]` → `[ANALOG-VIDEO]`, *addition*): time-base correction. Real tape playback looks very different with and without one, so it is a separate module rather than a hidden setting. It takes composite, S-Video and component (SD and 240p/288p, not RF or HD).
  - **Mode:** none (pass through); a **line TBC**, as in high-end S-VHS decks, which takes out line-to-line jitter and head-switch skew from the sync but follows the slow wander (flutter, vertical instability) against a slow reference; or a **full TBC / frame sync**, which re-clocks everything to a fixed reference, reading the sync and then the burst for sub-nanosecond timing.
  - **Burst timing:** *direct* (time the lines from the burst: broadcast, cameras, direct-colour VTRs), *heterodyne* (from sync, with a colour corrector that keeps the hue steady: VHS, Video8/Hi8, U-matic, Betamax playback, whose colour comes back on a crystal-stable subcarrier) or *auto* (the default: decided per field from whether the bursts move with the lines). Timing a deck's lines from its burst snaps them to whole subcarrier cycles: a jagged picture, as with a real TBC left in direct mode.
  - **What it can't fix:** a correction window (±1 line for a line TBC, ±16 for a full one, settable); errors beyond it stay. **Velocity compensation** (on by default): off, the timing change along each line stays as hue banding, as on decks that only corrected at the line's start.
  - **Frame store** (full TBC): a field that has lost its sync is replaced by a stored one at the same place in the colour sequence (freeze), or by black.
  - **Dropout compensation** (DOC): the dropouts the playback marked are filled from an earlier line (1H, B/W too; 2H on PAL, PAL-M, PAL-N and SECAM so the colour matches, with the chroma inverted where the subcarrier is in antiphase), recirculating down a long dropout.
  - **Output:** the reference's clean sync replaces the input's (the burst and the VBI stay); quantisation at 8 bits (the 1980s TBCs) or 10, on the 4fsc composite codes.
  - **Presets:** in-deck line TBC (S-VHS), 1980s broadcast TBC, frame synchroniser (approximate values).

### 2.3 Camera modules → `[ANALOG-VIDEO]` or `[DIGITAL-VIDEO]`

Each camera module simulates a typical camera or camcorder of its period and tier. The goal is the look, not a specific model.

- **Period:** early 70s, late 70s, early 80s, late 80s, early 90s, late 90s, 2000s or HD 2000s.
- **Tier:** consumer, pro or broadcast/TV.
- **Imager by period:** pickup tubes (vidicon, Plumbicon, Saticon; one tube with a stripe filter for consumer, three tubes for pro and broadcast), CCDs (one or three chip, with smear), and late-2000s CMOS (rolling shutter).
- **Processing:** gamma and knee, detail (aperture) correction, white balance, AGC and auto-iris, and noise.
- **Output:** a period-appropriate default, which can be overridden. SD cameras output 480i59.94 or 576i50. For composite or S-Video output, choose NTSC, PAL or SECAM.

### 2.4 Format modules

**Shared rules**
- Analog formats take `[ANALOG-VIDEO]` and output `[ANALOG-VIDEO]` (playback). Digital formats take `[DIGITAL-VIDEO]` and output both `[DIGITAL-VIDEO]` and `[RAW-VIDEO]`.
- Digital formats convert their input automatically to the format's native raster, subsampling and colour space.
- Each format implements the real system: its modulation and carriers, colour-under or component recording, its codec and bitrates, and its line standards. Where a real format did not exist in a standard (for example a PAL-only format), the module refuses that standard unless a "hypothetical" override is set.
- **Analog tape settings:** tape speed where the format had several (for example VHS SP/LP/EP), generations (dubbing), tape wear and dropouts, head wear and clogging, tracking error, and the deck's tier, which sets its TBC, comb filter and noise reduction.
- **Linear audio track** (#99; VHS, S-VHS, Betamax, ED Beta and U-matic; 8 mm had none, its sound is AFM): the
  deck has an optional `audio` input and an `audio` output, both `[ANALOG-AUDIO]` (every deck has them). The sound is recorded on the
  stationary audio head's track and played back: record and playback equalisation (cassette Type I's 3180/120 µs on
  VHS and Betamax, NAB's 3180/90 µs on U-matic), saturation (3% third harmonic at the maximum output level), the
  head's gap, spacing and azimuth losses as wavelengths (so LP and EP lose their top end from the speed alone), the
  neighbouring track's crosstalk, wow and flutter, hiss scaled by track width and speed, edge dropouts, the control
  track's buzz, and Dolby B on the stereo track. Ahead of it all (#203) is the record level: on the consumer decks
  (VHS, S-VHS, Betamax, ED Beta) an automatic level control by default, a peak-reading gain (10 ms attack, 2 s
  release) holding the peaks 4 dB under the maximum output level, within −30 to +26 dB of gain, one gain for both
  stereo tracks so the image holds; it pumps on dynamic material and breathes the noise floor up in pauses. With it
  off (U-matic's default, and the VHS and S-VHS pro edit deck presets), a manual record level trims the input
  (0 dB: line-up at the reference level, unchanged sample for sample). The flutter follows the same transport fluctuation, with the same
  phases, as the video's wow for each generation, at its own amplitude. Each generation re-records the track on its
  own deck. Unwired, the deck records silence, so the output plays the track's hiss and buzz (48 kHz, a block per
  field); wired, the audio must come in blocks at the field rate, and keeps its sample rate. Stereo into a mono track
  is mixed half and half; mono into a stereo track goes on both. The output is put back in time with the picture
  (the chain's latency taken off). Parameters (group *Audio*): *audio track* (mono, or stereo on two narrow tracks
  with Dolby B; U-matic's two tracks are fixed), *audio noise reduction*, *audio flutter* (weighted peak %; the
  transport scale sets it too), *audio ALC*, *record level* (dB, ALC off) and, advanced, the audio head's *azimuth*
  error (arc minutes) and the ALC's *attack* (ms), *release* (s) and *target* (dB re the maximum output level). The tape's dropouts
  and edge damage set the edge dropouts (#245). A dropout on the linear track is the tape lifting off the head: a
  spacing loss (54.6·d/λ dB, the lift drawn per flaw, 0.3–3 µm) that takes the treble and leaves the bass, read on
  the hiss as well as the signal; one flaw in ten also loses oxide, 4–20 dB at every frequency. Flaws are lengths of
  tape (a 2 ms ramp each way and a 12 ms mean hold at NTSC VHS SP), so a slower speed meets fewer a second, each
  longer: a third as many at EP, three times as long. The dropout rate's linear-track share is 5%, at NTSC VHS SP's
  speed. Edge damage is a slow, uneven lift (0.04 µm a unit on average, wandering over a few tens of mm of tape)
  with a little level loss, not more dropouts. Typical figures: VHS SP mono about 60 Hz–10 kHz and 43 dB (NTSC), LP and
  EP about 7 and 6 kHz; Betamax about 10 kHz at Beta I; U-matic 50 Hz–15 kHz and 46 dB. They are spec-sheet
  figures of the period's decks, recalled rather than checked against the IEC documents.
- **Hi-Fi / AFM audio** (#100; VHS and S-VHS Hi-Fi, Beta Hi-Fi, Video8 and Hi8 AFM): the sound frequency-modulated
  onto carriers the rotary heads record with the picture, and played back by real FM demodulation, so its faults come
  from the channel: VHS Hi-Fi at 1.3 and 1.7 MHz on 525 lines, 1.4 and 1.8 MHz on 625 (±150 kHz, recorded deep by
  their own ±30° heads); Beta Hi-Fi's four carriers, 1.38/1.53 MHz (left) and 1.68/1.83 MHz (right) alternating by
  track; 8 mm's 1.5 MHz (±100 kHz; mono, or stereo's L+R) and 1.7 MHz (±50 kHz, stereo's L−R). The record level and
  ALC are the linear track's (one setting for both), then each format's compander, a deviation limiter, FM, and the
  channel: the carrier's level falls with the tracking error (the video's, with its slant), the clog and the dropouts,
  drops out for the head switch's transient, and jumps in phase by the head-switch skew, a click the deck's hold
  doesn't wholly cover, so a faint buzz sits at drum-rate harmonics; the neighbouring track comes in through the azimuth
  (co-channel on VHS and 8 mm), Gaussian noise at the carrier-to-noise ratio (*AFM carrier level* scales the carriers),
  and the transport's timing error as a tiny phase wobble (near-zero wow and flutter). Dynamic range about 97 dB (VHS),
  93 (Beta), 85 (8 mm), 20 Hz–20 kHz. Where the carrier is lost (far off track, a clog) the deck **falls back**: the
  *audio output* switch (*Hi-Fi*, the default; *Normal*, the linear track; *Mix*, both half and half) crossfades to the
  linear track over 10 ms, and 8 mm, with no linear track, mutes. Whatever plays is what a copy records. *VHS Hi-Fi
  deck* (`hifi`) is off by default on VHS and on on S-VHS; Betamax's *Beta Hi-Fi deck* now records the sound too; ED
  Beta and 8 mm always record AFM; *AFM stereo* (8 mm) is on by default on Hi8, off on Video8. A Hi-Fi deck records
  the linear track from L+R (a mono track by default) and outputs stereo. The carrier-to-noise ratios, azimuth
  rejections and head mismatch are approximations set to the decks' published dynamic ranges. The picture's
  crosstalk into the sound is not modelled from the picture. The other way, the AFM tones in the video RF (Beta
  Hi-Fi's, 8 mm's 1.5 MHz carrier, and VHS Hi-Fi's residue: its carriers as the video heads read them, an effective
  −50 dB that costs the luma SNR under 0.5 dB) carry each generation's real FM deviation when audio is wired in, so
  the picture's faint AFM beat moves with the sound; silence, or nothing wired, leaves them plain tones, and the
  picture is the same however the video and audio units arrive (8 mm's L−R carrier at 1.7 MHz isn't in the video RF).
- **Digital tape and disc settings:** damage (dropped sync blocks, packets or sectors, shown with the format's real error concealment), and the bitrate where the format allowed more than one.

**VHS** (`format.vhs`, `[ANALOG-VIDEO]` → `[ANALOG-VIDEO]`): the colour-under engine with VHS's parameters, on 525 and 625 lines.
It takes composite (split by the deck's Y/C separator) or S-Video, NTSC, PAL, PAL-M, PAL-N, SECAM (recorded as
MESECAM) or B/W, and plays back composite.
- *Tape:* speed (SP, LP, EP; EP on PAL is hypothetical), dropouts (per second, median length, edge damage), and,
  advanced, the RF noise and the neighbouring track's crosstalk (scales, 1 = the speed's own).
- *Transport:* tracking error and its slant down the picture (noise, then a noise band), jitter, wow and flutter,
  head-switch skew (and, advanced, its transient) and tape tension.
- *Heads:* wear and clogging.
- *Deck:* consumer, prosumer or pro, which set the Y/C split, DOC, built-in TBC and noise reduction (each overridable,
  advanced); VHS HQ (the white clip raised, a detail enhancer on record, line-recursive luma and chroma noise
  reduction on playback); the chroma delay (how far right the colour lands; 100 ns by default); the picture control
  (edit, soft, normal, sharp); the deck format (a VHS deck, or an S-VHS deck playing the VHS tape, with S-VHS's deck
  classes); output (composite, or S-Video on an S-VHS deck or as a hypothetical); and, advanced, the playback comb.
- *Dubbing:* 1 to 10 generations, over composite (or S-Video, on an S-VHS deck or hypothetical), through an optional
  TBC.

Presets: fresh SP on a pro deck, home recording (SP, EP), HQ deck, rental tape, worn EP copy, fifth generation;
clogging head, bad tracking, stretched tape, played to death, camcorder tape, VHS tape on an S-VHS deck. Other
colour systems need *hypothetical*; component, RF and HD are refused.

**S-VHS** (`format.svhs`, `[ANALOG-VIDEO]` → `[ANALOG-VIDEO]`): `format.vhs`'s module on S-VHS's parameters (IEC
60774-3), with VHS's colour-under chroma, colour systems, speeds and damage. The luma FM carriers go up to 5.4 MHz
(sync tip) to 7.0 MHz (white) on both line counts, with a linear sub-emphasis after VHS's, so the luma reaches
about 5 MHz (−6 dB at 5.0 MHz) and the chroma is VHS's. Its parameters are VHS's, less HQ and the deck format, plus
the *tape type*: S-VHS tape, or VHS tape (S-VHS ET: about 4 dB noisier, a lower white clip and twice the set
dropouts). The deck classes are S-VHS decks': consumer (1H comb, DOC, no TBC), prosumer (JVC-style: 2H comb, line
TBC, field NR, YNR and CNR) and pro (2H comb, full TBC, the same NR). It plays out S-Video by default and dubs over
S-Video without *hypothetical*. Its transport defaults are a good deck's (10 ns of jitter, 0.5 µs of wow and of
head-switch skew; VHS's are 25, 1 and 1): S-VHS decks were the better-built ones, and the sharper picture shows
jitter more. Presets: fresh tape on a pro deck, home SP and EP, a JVC-style editing deck, ET, an
S-VHS-C camcorder, a second-generation edit over S-Video. The sub-emphasis, filters, heads, noise and ET's figures
are approximate. Playing S-VHS tapes on VHS decks (SQPB) is not emulated yet (#170).

**Video8** and **Hi8** (`format.video8`, `format.hi8`, `[ANALOG-VIDEO]` → `[ANALOG-VIDEO]`): the same module on the 8 mm
parameters (IEC 60843; vhs-decode's `video8.py` for the carriers and the chroma). Video8's luma FM runs 4.2 MHz
(sync tip) to 5.4 MHz (white), so the luma reaches about 3 MHz (−6 dB near 3.1 MHz); Hi8's runs 5.7 to 7.7 MHz,
about 5 MHz of luma. The chroma sits under at 47.25 fH on NTSC (about 743 kHz), recorded with the PI scheme (one
head's tracks inverted on every other line, a 1H comb), and at 46.875 fH on PAL (about 732 kHz) with VHS PAL's 90°
lag and 2H comb. SP and LP only. The parameters are VHS's less HQ, plus the *tape type*: MP (the default) or ME
(1.5 dB quieter, three times the set dropouts: its thin coating sheds as it ages). Video8 has the *deck format*: a
Video8 deck, or a Hi8 deck playing the Video8 tape (S-Video out and link, the Hi8 classes). Hi8's classes are consumer
(1H comb, DOC, no TBC), prosumer (EV-S9000 class: 2H comb, line TBC, digital NR) and pro (EVO-9850 class: full TBC);
it plays out S-Video and takes S-VHS's "good deck" transport defaults, Video8 VHS's. 8 mm decks hold the track with
ATF pilots, so the *tracking* help reads any error as the servo losing lock. Real colour systems: NTSC, PAL and B/W;
PAL-M, PAL-N and SECAM need *hypothetical*; component, RF and HD are refused. Presets: Video8 home camcorder SP and
LP, an old worn tape, the tape on a Hi8 deck over S-Video, a dub; Hi8 ME on a pro deck, an MP camcorder, an aged ME
tape, LP, a second-generation edit over S-Video. The emphasis curves, filters, heads, noise, ME's figures and Hi8's
dark clip are approximate. Every track also carries the ATF pilots (101, 117, 163 and 147 kHz, one per track in turn)
and the AFM audio carrier (1.5 MHz, modulated by the sound when audio is wired in), recorded into the RF at about −25 and −18 dB against the luma carrier
(approximate): *ATF pilot level* and *AFM carrier level* (advanced, 0–4, 1 nominal) scale them, for a deck recording
them too hot. At nominal they cost 0.5 dB of SNR at most; the AFM beats with the luma carrier. The pilots fall in the colour-under's
band (they'd come out 0.57–0.64 MHz from the subcarrier, and the comb doesn't cancel them: they aren't at half-line
offsets), so the playback chroma band-pass takes them out before the colour is converted up, as real decks' do (the
Sanyo VM-RZ1P's "Playback Chroma BPF" removes "the Y-FM, AFM and ATF signals"): its lower skirt, 0.2 MHz at −6 dB and
30 dB down below 0.16 MHz, is approximate. Video8 XR / Hi8 XR are not modelled.

**Betamax** (`format.betamax`, `[ANALOG-VIDEO]` → `[ANALOG-VIDEO]`): the same module on the Betamax parameters
(vhs-decode's `betamax.py` for the carriers and the chroma). The luma FM runs 3.6 MHz (sync tip) to 4.8 MHz (white) on
NTSC, 3.8 to 5.2 MHz on PAL and on an NTSC Beta Hi-Fi deck, and 4.75 to 6.15 MHz on SuperBeta: −6 dB near 3.1 MHz
(about 250 lines), near 3.55 MHz on SuperBeta, and near 2.8 MHz with the Hi-Fi deck's AFM high-pass. NTSC's chroma
sits under at 43.75 fH (about 688 kHz) with the PI scheme and a 1H comb. **PAL Betamax is not PI**: track A records
the chroma under at 43.875 fH and track B at 44.125 fH (vhs-decode, after *Television*, June 1980), so track A falls
90° a line behind B: VHS PAL's 90° lag, with its 2H comb. Speeds: Beta I, II and III on NTSC (40, 20 and 13.33 mm/s,
on 58.4, 29.2 and 19.5 µm tracks; Beta II the default), and PAL's one speed, Beta (18.73 mm/s, 32.8 µm; the id
`beta2`); Beta II's SNR lands about 1 dB above VHS SP, Beta I 3 dB above that, Beta III about 2 dB below. The
parameters are VHS's less HQ, with the deck format `beta|ed_beta` (an ED Beta deck playing the Beta tape has
S-Video and the ED Beta classes), plus *SuperBeta* (NTSC; hypothetical on PAL) and *Beta Hi-Fi deck*,
which records the sound as four FM carriers under the luma, two per track (1.38 and 1.68 MHz on track A, 1.53 and
1.83 MHz on B, modulated by the sound when audio is wired in), scaled by *AFM carrier level*. The FIR filters can't be as sharp as a real deck's band
filters, so the carriers' level (−40 dB) is an effective one: at nominal they cost under 0.5 dB of SNR. Real colour
systems as VHS's (SECAM as MESECAM, approximate); PAL Beta I and III, PAL SuperBeta and S-Video on a Betamax deck need
*hypothetical*.
Presets: a Beta II home deck, Beta III, SuperBeta Hi-Fi at Beta I, an old worn tape, a dub. The emphasis, filters,
heads, clips, noise and the AFM level are approximate.

**ED Beta** (`format.ed_beta`, `[ANALOG-VIDEO]` → `[ANALOG-VIDEO]`): the same module on ED Beta's parameters (Sony,
1988): Betamax's drum, chroma and phase schemes, with the luma FM raised to 6.8 MHz (sync tip) and 9.3 MHz (white) on
metal tape: −6 dB near 5.8 MHz (about 460 lines; the format claimed 500). Every ED Beta deck was a Beta Hi-Fi deck, so
the AFM carriers are always recorded (*AFM carrier level*); far below the luma carrier, they don't show. Speeds: Beta I
and Beta II (Beta II the default), SNR about 1 dB above S-VHS SP at Beta II and 3 dB better at Beta I. S-Video out and
the Y/C deck classes as S-VHS's and Hi8's ("Good deck" transport defaults). ED Beta decks were sold on NTSC: 625 lines
and other colour systems need *hypothetical*. Presets: Beta I on an EDV-9000-class deck, Beta II, an aged metal tape,
an S-Video edit dub. Few ED Beta recordings have been measured: past the carriers, its values are uncertain.

**U-matic** (`format.umatic`, `[ANALOG-VIDEO]` → `[ANALOG-VIDEO]`): the same module on U-matic's parameters (Sony, 1971;
carriers and colour-under frequencies from vhs-decode). *Band* replaces the speed (U-matic had one, 95.3 mm/s): Low Band
(3.8–5.4 MHz, the default; −6 dB near 3.3 MHz, about 250 lines), High Band (4.8–6.4 MHz, a PAL format: hypothetical on
NTSC; near 4.1 MHz) and SP (5.6–7.2 MHz; near 4.35 MHz). The chroma sits under at 43.75 fH on NTSC, 43.875 fH on PAL Low
Band and 59.125 fH (924 kHz) on PAL High Band and SP. Its tracks are kept apart by **guard bands**, not azimuth: no
crosstalk, no phase scheme and no comb, and a tracking error first only loses level (noise) before the head reaches the
neighbour (85 µm tracks and 52 µm guards on NTSC; about 95 + 70 µm on PAL Low Band, 125 + 40 µm on PAL High Band and SP:
approximate). SNR: Low Band about Betamax's at Beta II, High Band 1 dB and SP 2 dB better. Deck classes: industrial
(VO-2600: notch, no TBC), industrial edit (VO-5850: line TBC) and broadcast (BVU-800/950: full TBC); its own "Ordinary"
transport defaults: the heavier transport's jitter, wow and flutter (0.15 %) at a good home deck's level, the head-switch
skew a home deck's (flagging and tearing without a TBC). Composite only (S-Video hypothetical). Real colour systems as
VHS's (SECAM as MESECAM, approximate). Copies can also go over U-matic's **dub link** (*dubbing link* `dub`, Y/688 kHz):
the played-back luma and the colour-under band as it came off the tape, which the next deck records as it is. The chroma
skips the Y/C split and the conversion up to the subcarrier and back, so three generations keep about 2.5–3 dB more of
it at 0.5 MHz than over composite; each tape's noise still builds. The link carries no TBC (refused with a dubbing TBC),
and the deck's noise reduction, picture control and DOC aren't on it. The *deck format* (`deck`: the tape's band, the
default, or a Low Band, High Band or SP deck) plays the final tape on a deck of another band, as real decks allowed:
High Band and SP decks switch down to Low Band, a PAL SP deck (BVU-950P) plays High Band too, and a Low Band deck plays
a High Band tape in black and white (its demodulator clamped to the sync tip, it finds no colour-under at 688 kHz;
softer through its low-pass). SP on a Low or High Band deck, and High Band decks on NTSC, are hypothetical. Presets:
Low Band industrial, High Band broadcast (PAL), SP broadcast, played without a TBC, a dub over the dub link, a High
Band tape on a Low Band deck (PAL). The emphasis gain, filters, heads, clips and noise
are approximate.

**miniDV** and **Digital8** (`format.minidv`, `format.digital8`, `[DIGITAL-VIDEO]` → `[DIGITAL-VIDEO]` and `[RAW-VIDEO]`): the
DV engine with DV25 (IEC 61834), FFmpeg's `dvvideo`. Digital8 is the same bitstream on Hi8/Video8 tape. Input is
converted to 720 × 480 4:1:1 (525/60) or 720 × 576 4:2:0 with DV's line-sequential chroma (625/50), BT.601, bottom
field first. Output 0 is the decoded picture, output 1 the DIF stream (a `.dv` file).
- *Recording:* the standard (auto follows the input's rate: 25 and 50 Hz → 625, else 525) and the aspect ratio (auto,
  4:3, or 16:9, recorded anamorphically and flagged in the stream).
- *Tape:* error bursts per second along the tracks and their median length in sync blocks. The deck's error
  correction fills up to 11 lost sync blocks per track, so short bursts vanish and longer ones lose whole blocks.
- *Heads:* the share of the time a head is clogged (every other track lost) and, advanced, the share of clogs that
  take both heads (the frame is lost).
- *Deck:* concealment (the previous frame's macroblocks, as decks do; or none, the errors flagged in the stream and
  shown as grey blocks or decoded as they are); what a lost frame shows (freeze, blue or black screen); and,
  advanced, the error correction.

Lost blocks are scattered over the picture by DV's macroblock shuffling, never a band. The `[RAW-VIDEO]` stream is
what the deck outputs: concealed blocks are the previous frame's data, flagged as such (STA), so it stays a valid
`.dv` file. Presets: fresh tape, used tape (the default), worn tape, clogging head, dying tape; Digital8 adds an old
Video8 tape.

**DVCAM**, **DVCPRO**, **DVCPRO50** and **DVCPRO HD** (`format.dvcam`, `format.dvcpro`, `format.dvcpro50`,
`format.dvcpro_hd`, #31): the same engine, settings, presets and outputs as miniDV, for the professional DV formats.
Their wider tracks (DVCAM 15 µm, DVCPRO 18 µm, against miniDV's 10) fail less, so their default tape is cleaner: a
burst every few seconds, mostly corrected.
- *DVCAM* (Sony) records miniDV's DV25 bitstream: 4:1:1 on 525, 4:2:0 on 625.
- *DVCPRO* (Panasonic, SMPTE 314M, D-7) is 25 Mbit/s 4:1:1 on both systems, so 625 halves the colour's horizontal
  detail instead of its vertical.
- *DVCPRO50* (SMPTE 314M) is 50 Mbit/s 4:2:2: two DV channels a frame (20 or 24 tracks), twice the bits. Its tape
  passes four heads, so a clogged head loses every fourth track.
- *DVCPRO HD* (SMPTE 370M, D-12) is 100 Mbit/s 4:2:2 BT.709, the HD picture subsampled horizontally before coding,
  which is much of its look: 1080i as 1280 × 1080 (59.94 Hz) or 1440 × 1080 (50 Hz), top field first, four channels;
  720p as 960 × 720 at 59.94 or 50 frames/s, two channels; always 16:9, the pixel aspect (3:2 or 4:3) stretching it
  back. A *Raster* setting (auto: 720p for progressive input at 50 Hz or more, else 1080i) replaces the aspect ratio,
  and the standard is 59.94 or 50 Hz. The squeeze is a proper anti-alias filter (a 60 dB Kaiser-windowed sinc at the
  recorded width's Nyquist frequency), so detail beyond it is lost, not folded back. Four heads, as DVCPRO50.

**DVD-Video** (`format.dvd`, `[DIGITAL-VIDEO]` → `[DIGITAL-VIDEO]` and `[RAW-VIDEO]`): the MPEG engine with MPEG-2 Main
Profile at Main Level (ISO/IEC 13818-2, the DVD-Video Book), FFmpeg's `mpeg2video`. Input is converted to 4:2:0
(MPEG-2 siting), BT.601, at 720, 704 or 352 × 480 (525/60) or 576 (625/50), or 352 × 240/288 progressive (SIF),
keeping an interlaced input's field order. Output 0 is the player's picture, output 1 the MPEG-2 video stream (a
`.vob` program stream in 2048-byte packs, or a `.m2v` elementary stream).
- *Recording:* the standard (auto follows the input's rate), the resolution, the aspect ratio (auto, 4:3, or 16:9 at
  720 and 704 only, anamorphic; wide input at 352 is letterboxed) and film: 23.976 and 24 frames/s progressive input
  on 525 is coded as 24 pictures a second flagged for the player's 2:3 pulldown (`repeat_first_field`), as film
  DVDs are; or converted to 29.97 interlaced first.
- *Encoding:* VBR (average and peak, up to 9.8 Mbit/s) or CBR, through the 1.8 Mbit VBV buffer; one or two passes
  (two analyse the whole programme first; the frames wait in a temporary file, about 0.9 GB a minute, and the output
  comes at the end); the GOP length (auto: 15 on 525, 12 on 625 and for film; at most 36 or 30 fields) and B-pictures;
  and, advanced, closed GOPs and the encoder: an authoring encoder's careful decisions or a recorder's real-time ones.
- *Disc:* the title's sectors lie on a single-layer disc's spiral (CLV, 0.74 µm pitch, from 24 mm out; where the
  title starts is advanced). Scratches on the read side, each with a length, width and direction (radial, any way,
  or along the track), take the track under them at every turn they cross: a fraction of a millimetre straight
  across, centimetres where a scratch runs along the track. Disc rot takes spots, more towards the rim. The drive's
  RS-PC error correction fills up to 6.35 mm of erased track in each 16-sector ECC block; a block with more is lost
  whole (advanced: correction off, and any erased sector is lost). Lost sectors' bytes are cut from the stream.
- *Player:* on read errors, skip (decode what was read: FFmpeg conceals the missing slices, and the damage spreads
  through predicted pictures until the next I-picture) or freeze (hold the last good picture until a clean
  I-picture). Output interlaced (480i/576i: film through 2:3 pulldown at 29.97 frames/s, progressive frames as
  interlaced ones) or progressive scan (pictures as decoded).

Presets: Hollywood DVD (7 Mbit/s two-pass VBR), recorder XP (9), SP (5), LP (2.5, half D1), EP (1.6, half D1) and
SLP (1, SIF), and a budget disc (3 Mbit/s CBR); and, combining with those, the disc: pristine, played (a few fine
radial scratches, all corrected; the default), rental (scratches every way), badly scratched (wiped round and round)
and disc rot. Every stream is checked against the DVD-Video rules in the tests.

**Video CD** (`format.vcd`, `[DIGITAL-VIDEO]` → `[DIGITAL-VIDEO]` and `[RAW-VIDEO]`, #33): the MPEG engine with MPEG-1
(ISO/IEC 11172-2, the White Book), FFmpeg's `mpeg1video`. Input is converted to SIF: 352 × 288 at 25 frames/s (625)
or 352 × 240 at 29.97 (525), progressive, 4:2:0 with MPEG-1's centred chroma, BT.601, 4:3 (wide input letterboxed).
Output 0 is the player's picture, output 1 the MPEG-1 video stream, which the Raw Digital Output
writes as the Video CD's own `.mpg`: an MPEG-1 system stream in 2324-byte packs, one a Mode 2 Form 2 sector, at the
CD's 75 sectors a second (FFmpeg's `vcd` muxer, which fills unused sectors with empty ones).
- *Recording:* the standard (auto follows the input's rate) and film: 23.976 and 24 frames/s progressive input on
  525 is coded at 23.976 frames/s (frame_rate_code 1), every frame kept, and output at that rate; or converted to
  29.97 first.
- *Encoding:* a constant 1.15 Mbit/s through the 40 KiB VBV buffer, as the White Book has it; the stream is flagged
  as constrained parameters. One or two passes, the GOP length (auto: 18 on 525, 15 on 625, as FFmpeg's `-target
  vcd`; at most 36 or 30 fields) and B-pictures; advanced, closed GOPs and the encoder.
- *Disc:* a 74-minute CD's spiral (CLV at 1.2 m/s, 1.6 µm pitch, from 25 mm out: a sector is 16 mm of track), with
  the same scratches and rot as DVD's, seen through the CD's wider laser spot (0.8 mm at the surface). A Video CD's
  Mode 2 Form 2 sectors have no error correction but CIRC: it fills up to 2.4 mm of erased track within each
  17.6 mm its de-interleaving spans (108 frames); more, and every sector the erasure reaches is lost. So a few
  scratches crossing the track close together beat it, on every turn they share, where a DVD's 6.35 mm per 82.5 mm
  block fills them. Rot's spots (median 3 mm) are lost on a CD where a DVD mostly corrects them.
- *Player:* its output: *TV* (the default), as a disc player sends it, at 720 × 576 / 480 interlaced: each SIF line
  in both fields (so the lines show doubled), 352 samples scaled onto the 704 of the nominal picture, and film
  through 2:3 to 29.97 frames/s; or *as decoded*, a computer's player's SIF (film at 23.976). On read errors, skip
  or freeze, as on DVD.

Presets: a pressed Video CD (authoring encoder, two B-pictures) and a burned CD-R (a real-time encoder, no
B-pictures); and, combining with those, the disc: pristine, played (three fine radial scratches, all corrected; the
default), rental (scratches every way), badly scratched (wiped round and round) and disc rot. Every stream is
checked against the Video CD's rules in the tests, as is one coded with FFmpeg's `-target vcd` settings.

**Super Video CD** (`format.svcd`, `[DIGITAL-VIDEO]` → `[DIGITAL-VIDEO]` and `[RAW-VIDEO]`, #33): the MPEG engine with
MPEG-2 MP@ML (IEC 62107), FFmpeg's `mpeg2video`, on the same CD as the Video CD. Input is converted to 480 samples
a line, ⅔ of BT.601's 720: 480 × 576 at 25 frames/s (625) or 480 × 480 at 29.97 (525), interlaced or progressive
as the input is, 4:2:0, 4:3 or 16:9. Under the ITU convention the nominal picture is ⅔ of 704 too, so the pixels
are 18:11 (625) or 15:11 (525) for 4:3, and 24:11 or 20:11 for 16:9. Output 0 is the player's picture, output 1
the MPEG-2 video stream, which the Raw Digital Output writes as the disc's own `.mpg`: an MPEG-2 program stream in
2324-byte packs, one a Mode 2 Form 2 sector (FFmpeg's `svcd` muxer, which keeps no sector rate).
- *Recording:* the standard (auto follows the input's rate), the aspect ratio (auto: 16:9 for wide input) and
  film: 23.976 and 24 frames/s progressive input on 525 is coded at 23.976 with soft 2:3 pulldown flags, as on DVD,
  or converted to interlaced 29.97 first.
- *Encoding:* VBR or CBR, at FFmpeg's `-target svcd` rates by default (2.04 Mbit/s average, 2.516 peak; the disc
  allows 2.6 Mbit/s of video) through DVD's 1.8 Mbit VBV buffer. One or two passes, the GOP length (auto: 18 on
  525, 15 on 625, 12 for film) and B-pictures; advanced, closed GOPs and the encoder.
- *Player:* as the Video CD's: *TV* (the default) scales the 480 samples to 720 and sends the pictures interlaced
  (film through 2:3), *as decoded* gives the disc's 480-sample pictures (film at 23.976); on read errors, skip or
  freeze.
- *Disc:* as the Video CD's. Its pictures are about twice as big, so they span more sectors and a lost sector
  breaks more of them; a title whose first I-picture is lost starts blank until the next.

Presets: a pressed disc (authoring encoder, 2.3 Mbit/s VBR), a burned CD-R (a real-time encoder at a constant
2.04) and a film on two discs (1.5 Mbit/s, two passes); and, combining with those, the Video CD's disc presets.
Every stream is checked against the Super Video CD's rules in the tests, as is one coded with FFmpeg's `-target
svcd` settings.

**HDV** (`format.hdv`, `[DIGITAL-VIDEO]` → `[DIGITAL-VIDEO]` and `[RAW-VIDEO]`, #32): the MPEG engine with MPEG-2
Main Profile, 4:2:0, constant bit rate, BT.709, recorded as an MPEG transport stream on DV tape (IEC 61834-11).
Two systems: *HDV 1080* (Sony, Canon) at 1440 × 1080 with 4:3 pixels (16:9), High-1440 Level, 25 or 29.97
frames/s by the input's rate, interlaced top field first; progressive input at that rate (25p, 30p) as progressive
segmented frames (an interlaced sequence, each picture flagged `progressive_frame`); 23.976 and 24 frames/s film on
59.94 either as Sony's 24A mode records it (24 pictures a second with soft 2:3 pulldown flags) or as Canon's 24F
does (the 2:3 recorded into 59.94i fields, no flags); 25 Mbit/s, GOPs of 15 pictures (12 for film), two B-pictures between references, open. *HDV 720* (JVC) at
1280 × 720 progressive, 23.976 to 59.94 frames/s, High-1440 Level but High at 59.94 (1280 × 720 at 59.94 passes
High-1440's 47 Msample/s); 18.3 Mbit/s of video (about 19.4 for the whole stream), GOPs of 6 (12 at 50 and 59.94),
closed. The specification isn't public: HDV 720's rate, the open and closed GOPs and 720's 12 at 50/60p are as
reported of the cameras; the VBV buffer is High-1440's ceiling (7.3 Mbit). Output 0 is the deck's
picture, output 1 the video stream, written as a `.m2t` transport stream. The medium sees the stream as 188-byte
packets: one PES packet per picture, with audio (MPEG-1 Layer II at 384 kbit/s) and the PAT and PMT taking their
share of packets.
- *Recording:* the system (auto: HDV 720 for 720-line input, else HDV 1080) and film: *flags* (Sony's 24A, the
  default) or *in the fields* (Canon's 24F, and Sony's plain 24). Through the deck both are 59.94i; as decoded, 24A
  gives the film frames, 24F the fields with two pictures in five combed.
- *Encoding:* advanced, the encoder: a camcorder's real-time chip (the default) or an authoring encoder.
- *Tape:* miniDV's tape (above): error bursts a second and their median length in sync blocks, a burst running on into
  the next tracks; head clogs and the share that take both heads; error correction (advanced). The stream fills
  each track's video sector (135 sync blocks of 77 bytes), 10 or 12 tracks to a DV frame time. The outer code is
  interleaved over 16 tracks: an ECC block corrects up to 176 erased sync blocks; past that, every erased sync
  block's packets are lost, and the picture breaks up until the next I-picture: HDV's half-second break-up, where DV
  would lose a few macroblocks. A clogged head loses every other track, far more than the code fills. Presets
  (fresh, used, worn, clogging head, dying) and the tape condition and heads scales; the default is a fresh tape
  (a break-up every few minutes). The 16-track interleave is from a 2006 DVinfo.net thread on HDV 1080, not the
  specification, and is taken for HDV 720 too; HDV 1080's stream (about 26 Mbit/s here) slightly overfills a DV
  video sector, so its tape runs some 4 % long.
- *Deck:* *HD output* (the default) scales HDV 1080's 1440 samples to 1920 and sends it interlaced (film through
  2:3), HDV 720 as it is; *as decoded* gives the tape's raster (film at 23.976). On tape errors, skip or freeze.

Every system and rate is checked against HDV's rules in the tests, and a dropout's break-up is checked to run
exactly to the next I-picture.

**Formats, by build priority.** Priority weighs popularity against feasibility. "Shared engine" means a module
mostly adds a parameter set to an engine built earlier. The issue tracker holds the detailed parameters.

| Priority | Format | Type | Basis |
|---|---|---|---|
| **P0 — MVP** | VHS (SP/LP/EP) | Analog tape | Builds the shared colour-under tape engine |
| | miniDV / Digital8 (DV25) | Digital tape | FFmpeg `dvvideo` with real DIF-block damage and concealment |
| | DVD-Video | Disc | FFmpeg MPEG-2 with real DVD constraints |
| **P1** | S-VHS | Analog tape | Shared engine, VHS family |
| | Video8 / Hi8 | Analog tape | Shared engine |
| | Betamax (Beta I/II/III, SuperBeta) | Analog tape | Shared engine; Betamax and ED Beta done (#29) |
| | U-Matic (Low Band / High Band / SP) | Analog tape | Shared engine; format.umatic with the dub (Y/688 kHz) link: done (#30) |
| | DVCAM / DVCPRO / DVCPRO50 / DVCPRO HD | Digital tape | DV infrastructure (FFmpeg encodes all of them); done (#31) |
| | HDV (1080i / 720p) | Digital tape | FFmpeg MPEG-2 (MP@H-14, MP@HL for 720p60) as a transport stream on DV tape, its dropouts breaking the picture up to the next I-picture; done (#32) |
| | Video CD / Super Video CD | Disc | FFmpeg MPEG-1 / MPEG-2 on the DVD's disc model with a CD's geometry and CIRC; done (#33) |
| | LaserDisc (CAV/CLV) | Disc | Direct-FM composite (reference: ld-decode) |
| | Betacam SP | Analog tape | Builds the component (CTDM) tape engine |
| **P2** | Betacam (oxide) | Analog tape | Component engine |
| | MPEG IMX, Betacam SX, XDCAM, XDCAM EX | Digital tape / disc | FFmpeg MPEG-2 profiles |
| | Digital Betacam | Digital tape | Generic intra-DCT codec (Sony's codec is proprietary) |
| | HDCAM | Digital tape | Generic intra-DCT codec, 1440×1080 3:1:1 |
| | 1-inch Type C | Analog tape | Builds the direct-FM tape engine |
| | 2-inch Quadruplex (low band / high band) | Analog tape | Direct-FM engine plus a segmented (banding) head model |
| **P3** | HDCAM SR *(assumed to be what "HDCAM PRO" means; to be confirmed)* | Digital tape | Generic intra-DCT codec |
| | 1-inch Type A / Type B | Analog tape | Direct-FM engine (Type B is segmented) |
| | Philips VCR / VCR-LP / Grundig SVR | Analog tape | Shared engine, PAL only |
| | Philips Video 2000 | Analog tape | Shared engine, PAL only |
| | D-VHS (maybe) | Digital tape | FFmpeg MPEG-2 transport stream |
| | W-VHS (maybe) | Analog tape | Analog HD component; needs its own engine |

### 2.5 Output modules

- **Video File Output** (`[DIGITAL-VIDEO]`): writes the `[DIGITAL-VIDEO]` video **as-is**. It does not scale, change the frame rate or deinterlace, and interlaced material stays interlaced with its field order flagged. An optional `[DIGITAL-AUDIO]` input takes the graph's audio; unwired, the source file's audio is passed through. Each codec has profile, quality and bitrate settings:

| Codec | Profiles | Rate control and quality | Interlacing | Containers |
|---|---|---|---|---|
| **x264** (H.264) | High, High 10, High 4:2:2, High 4:4:4 Predictive | CRF (0–51; 0 = lossless, which forces High 4:4:4 Predictive), or target bitrate (1- or 2-pass, with optional max rate and buffer); speed preset (ultrafast … placebo); tune (none, film, grain, animation); keyframe interval | Interlaced coding (PAFF/MBAFF), TFF or BFF | MKV, MP4, MOV |
| **x265** (H.265) | Main, Main 10, Main 4:2:2 10, Main 4:4:4, Main 4:4:4 10, Main 12 | CRF (0–51) or lossless, or target bitrate (1- or 2-pass); speed preset; tune (none, grain, psnr, ssim); keyframe interval | Field coding (TFF or BFF), or woven frames with the field order flagged, for players without HEVC field support | MKV, MP4, MOV |
| **ProRes** (`prores_ks`) | Proxy, LT, 422, 422 HQ, 4444, 4444 XQ | Each profile sets the bitrate; a quality setting (qscale) and quantiser matrix fine-tune it | Interlaced coding, TFF or BFF | MOV |

  - **Profile:** auto (the default) picks the lowest profile that holds the input's subsampling and bit depth (ProRes: 422 HQ, or 4444 for 4:4:4). Subsampling the chosen profile can't store is converted to the nearest it can, per field for interlaced material (so the two fields' chroma never mix): 4:1:1 and 3:1:1 to 4:2:2, 4:1:0 to 4:2:0 (keeping the vertical resolution), 4:2:2 into a 4:2:0 profile, 4:2:0 or 4:4:4 into ProRes 422. R'G'B' is matrixed to Y'CbCr. The GUI warns when this happens, and `mrvs render` prints it. A profile of another codec is refused.
  - **Bit depth** follows the profile (8, 10 or 12; auto takes the input's where the profile allows), with an ordered dither when it drops (advanced: off rounds).
  - **x264's profile is a ceiling:** the encoder writes the lowest the stream needs, and the `ultrafast` speed turns off the tools that need High (it writes Constrained Baseline).
  - **x265 field coding** codes each field as its own half-height picture at the field rate (`interlace=tff|bff`). FFmpeg 8.1 decodes such files as separate fields and containers report the field size; MRVS's Digital Video Source weaves them back into frames, but other players may show half-height pictures, so x265 codes woven by default.
  - **Two passes** (x264, x265 at a target bitrate) keep the frames in a temporary file between the passes; the file is written at the end.
  - **Audio:** with the audio input wired, the graph's audio, encoded in the container's own codec: PCM in MKV, MOV and MXF (16-bit, or 24-bit from deeper audio and always in MXF), bit for bit; AAC in MP4. It starts with the first frame, a ranged render's included, and holds sync to the sample. Unwired, or with *file*, the source file's audio: copied when the container takes it, otherwise converted the same way. *PCM* and *AAC* force that codec (a source file already in it is copied); *none* writes no audio. Its block rate must be the video's frame rate or a whole multiple of it (an analog chain's audio, a block per field, is joined into a block per frame), and MXF takes 48 kHz only: what a container or codec can't take is refused before anything is written, with what to set on the source.
  - **Presets:** Lossless (x264 QP 0), Archive (ProRes 422 HQ), High quality (x264 CRF 16, auto profile: High 4:2:2 for 4:2:2 material), Web (x264 CRF 20, High, 4:2:0 8-bit), Small (x265 CRF 24, 10-bit: Main 10). Defaults: x264, auto profile, CRF 18, speed slow, keyframes every 2 s. Pipeline files from before format 2 stored the preset's name; they are upgraded to its values (rounding as before, not dithering).
  - **Missing encoders** (`ffmpeg-free` has no x264 or x265) are refused when the pipeline is built, before anything is written, with how to get them; the GUI (#24) disables the codec with that message (`VideoCodec::available`).
  - **Full raster:** to keep blanking and sync for analysis, digitise with the ADC's full-raster area; the output writes whatever raster it is given (a size the coded subsampling can't divide is refused with the reason).
  - Colour metadata (primaries, transfer, matrix, range), field order and pixel aspect ratio are always written.
- **Raw Digital Output** (`output.raw_digital`, `[RAW-VIDEO]`): writes a digital format's stored bitstream **as-is**, damage and all: the DV decks' `.dv`, DVD's `.vob` or `.m2v`, (Super) Video CD's `.mpg`, and later the other MPEG-family formats. Nothing is re-encoded or re-timed; packets keep their timestamps (DVD film keeps its field time base and pulldown flags). No file is created until the first packet.
  - **Container:** *native* by default, from the file's extension, else the medium's own (`.dv`, `.vob`, `.m2t`, `.mxf`, the (Super) Video CD's sectors; `.m2v` for an elementary stream). A file whose extension is the medium's own container's gets that container: a (Super) Video CD's `.mpg` is written in its 2324-byte sectors, not as a plain program stream (choose *MPEG program stream* for that). Any other container the codec allows repackages the packets unchanged into it (DV → `.dv`, MOV, MKV, MXF; MPEG-1 → Video CD, MPG, MKV; MPEG-2 → VOB, MPG, Super Video CD, TS, MXF, MKV, M2V); a container the codec can't go in is refused with the ones it can. Repackaging keeps every coded picture byte for byte, so damage stays, but not the medium's own structure: a VOB's 2048-byte packs and navigation packs are gone, so the result is no longer a DVD file. In `.dv`, FFmpeg's muxer writes each frame's subcode and VAUX blocks itself (timecode, date, and the aspect flag from the stream), and its audio blocks when it carries audio; the header and video blocks are as recorded.
  - **Audio** (passed through from the source file, timed from its video's start and trimmed by `--range`, as the Video File Output does):
    - *In the file* (the default): copied when the container takes the codec, otherwise converted to the container's own (VOB → AC-3, `.dv` → 16-bit 48 kHz stereo PCM in the DIF stream, MPG/TS → MP2, (Super) Video CD → 224 kbit/s 44.1 kHz stereo MP2, MXF → 24-bit PCM). `.m2v` takes no audio, so it goes to a sidecar there.
    - *Never converted:* copied into the file when the container takes the codec untouched, otherwise copied untouched to a sidecar.
    - *Separate file:* always a sidecar.
    - *None.*
    - The sidecar has the output's name with a `.mka` extension. Matroska takes any audio codec, so it holds the source's packets unchanged over the rendered range, cut where the video ends, and lines up with the video file when the two are played together. A source without audio writes no sidecar.
    - DV's own audio (damage, 12-bit modes) isn't simulated here: it is passed through (#106).
- **Preview** (GUI only): picture, waveform monitor and vectorscope, with an option to show the full raster including blanking and sync.
  - Any node's output can be previewed (a sink at its input); an `[ANALOG-VIDEO]` signal through a default ADC.
  - Audio meters (#228): the node's audio outputs (a sink's audio inputs) beside the picture, per channel the frame's sample peak against full scale (dBFS, or dBu at the analog alignment), a clip light, a 400 ms peak hold and the momentary loudness (EBU R128); a module's audio limit (a tape's MOL, from the live check) is a red mark the bar turns red above. An audio port can be the target: its waveform, a frame being one block.
  - The timeline scrubs the pipeline's length; frames and fields can be stepped one at a time.
  - Frames are cached, and the cache is dropped when anything the previewed node depends on changes (not when a node moves or something downstream changes). A changed parameter shows on a 480i VHS pipeline in under a second in Fast quality.
  - Quality: *Full* is the render's; *Fast* halves the analog sample rates that are `auto` (×2 instead of ×4, the tape's RF too): close to the render, not identical.
  - A frame is the render's frame: the run starts a frame early so the modules with memory have settled.
  - The cost of each module (time, share, time per unit) is shown for the preview's runs and in the render window, to find the bottleneck.
  - **Waveform monitor:** a digital frame as luma, R'G'B' parade or Y'CbCr parade, 0–100 % graticule. An `[ANALOG-VIDEO]` signal as volts over the whole line (sync, burst and blanking included), each channel or a parade, graticule in IRE (525 lines, with the setup marked) or mV.
  - **Vectorscope:** 75 % or 100 % bar targets and the burst. A composite or S-Video signal is demodulated line by line, locked to each line's burst (as a TV's decoder is, so tape timing errors don't smear it); lines without burst are skipped. PAL as received (±V, both sets of targets) or with the V switch undone (+V). YPbPr and RGB from their channels; SECAM and monochrome have no vector display, so the scope reads the decoded picture. Gain ×1, ×2 or ×5.
  - **Line select:** a click on the picture (or raster) narrows both scopes to that line; Esc shows them all again.
  - **Full raster** (`[ANALOG-VIDEO]`): every sample of every line as volts, the sync tip black and peak white white, woven as a frame, the fields stacked or one field, any channel; the deck's dropouts tinted red. The pointer reads line, µs, volts and dropout.
  - **A/B:** keeps the previewed node as B; selecting another (A) shows both at the same frame and quality, split by a line you drag, or side by side. The graph marks B.

### 2.6 Utility modules

**Video** (`[DIGITAL-VIDEO]`):

- **Crop / Pad** (`utility.crop_pad`): pixel-exact. Samples are copied, never rescaled, and the pixel aspect ratio is
  kept.
  - Crop each side, then pad each side with black. Every edge falls on whole chroma samples (even on 4:2:2 and
    4:2:0, a multiple of 4 on 4:1:1; rows in fours on interlaced 4:2:0), or it is refused with the step to use.
  - Moving an interlaced picture by an odd number of rows swaps its fields, so the field order label flips (TFF ↔
    BFF), as when a real frame is shifted by a line.
  - **Shapes:** centre-cut crops the sides of a wider picture to 4:3 (with a pan), and pillarbox pads a narrower
    one out to 16:9, both from the frame's display aspect (1920 → 1440, anamorphic 720 → 540).
  - **Presets:** 720 → 704 (the BT.601 active picture), 704 → 720, centre-cut 16:9 → 4:3, pillarbox 4:3 → 16:9.
- **Resize** (`utility.resize`): to a width and height (either kept when not set) with a point, bilinear, bicubic or
  Lanczos (3-lobe) kernel; the filtering kernels widen when downscaling, so nothing aliases.
  - The picture keeps its shape (the pixel aspect ratio follows), or keeps the pixel aspect ratio and stretches.
  - Interlaced material is scaled field by field. Turned off, the woven frame is scaled as one picture, as cheap
    scalers did: the fields bleed into each other and moving edges comb.
  - **Presets:** 720×576, 720×480, 1280×720, 1920×1080.
- **Standards Converter** (`utility.standards_converter`): between 50 Hz and 59.94 Hz, field by field, like a period
  standards converter. The running time is kept (25 frames become 29.97), so the audio stays in sync.
  - **Audio** (#199): an optional `[DIGITAL-AUDIO]` input, cut at the frame rate or a whole multiple of it (an analog chain's field blocks), and an `audio` output. The audio is re-cut at the same speed into a block per output frame, so its samples pass through bit for bit with no delay, and the last block is padded with silence to the end of the last frame. In a ranged render, the blocks count from the range's first frame at the output rate. Wiring the audio output with the input left unwired is refused.
  - **Target:** auto (the other one), 625/50 or 525/59.94. SD changes between 576 and 480 lines (486 counts as 480;
    480i is bottom field first, 576i top field first) and keeps its shape (PAR 12:11 ↔ 10:11, 16:11 ↔ 40:33); other
    sizes only change their rate. Interlaced stays interlaced at 25 or 29.97 frames, progressive at 25/29.97 or
    50/59.94.
  - **Method:** field drop/repeat (the oldest: each output field is the nearest source field, so motion judders);
    field blend (1980s electronic converters: the two nearest fields mixed by time, smooth, but every moving edge
    shows twice, the familiar double image); motion-compensated (late 1990s: the two fields interpolated along
    their motion, so moving objects stay whole; where the motion can't be found, it falls back to the blend).
  - **Vertical interpolation:** line repeat, 2-line, 4-line (the default) or 6-line. Advanced: the motion search
    range (±32 samples across, half that down).
  - **Presets:** early field drop/repeat converter, 1980s electronic converter, late-1990s motion-compensated
    converter (approximate).

**Audio** (`[DIGITAL-AUDIO]`):

- **Audio Conform** (`utility.audio_conform`): re-cuts audio to another video rate by playing it faster or slower,
  block for block (block *k* out holds block *k* in), for a source whose rate conversion is **speed**: film's PAL
  speed-up (24 → 25, 4 % fast) and slow-down (25 → 24 or 23.976). Same sample rate and bits.
  - **Block rate:** the picture's unit rate, 23.976 to 60 (film fields at 47.952 and 48 included); the speed is it
    over the input's, from ½× to 2×.
  - **Method:** resample (the pitch moves with the speed, as a telecine's did: two thirds of a semitone up at 25
    from 24) or time-stretch (the pitch kept, by WSOLA, within ±10 ms of the nominal position).
  - Output sample *n* comes from input position *n* × speed in exact integers, so the audio stays with the picture
    over any length (resampled: to the sample over ten minutes at 25 → 29.97).
  - **Presets:** PAL speed-up, PAL speed-up pitch corrected, PAL slow-down to 24, PAL slow-down to 23.976.

## 3. Pipelines

- A pipeline is a directed graph of modules saved as a versioned JSON file. A file saved by an older version still loads after a format change.
- Every random process (noise, dropouts, jitter) is seeded, so the same pipeline file and seed produce the same output on any machine.
- CLI: `mrvs render pipeline.json -i input.mp4 -o output.mkv [--seed N] [--set node.param=value]`. A pipeline with several outputs takes `-o` once for each: a file goes to the output that takes its extension, or to the one named as `-o LABEL=FILE`.

## 4. Out of scope for now

CRT display simulation, and real-time capture or playback hardware. (Audio simulation, once here, is being built
for v0.4: the signals and converters first, then the linear tracks (done), the hi-fi tracks, AFM and PCM.)

## 5. Open questions

- **"HDCAM PRO":** assumed to mean HDCAM SR. Confirm, or name the intended format.
