# Impairment guide

What each damage and impairment setting looks like, what causes it in real equipment, and what some of its values look like, module by module, with each module's presets. The same help is in the GUI's tooltips (and the ticks under the sliders) and in `mrvs modules TYPE`. Where a module has Simple mode, its scales (0 pristine to 7 ruined) are listed too, each level in the same words.

The stills are one frame of a test picture (FFmpeg's `testsrc2` and Mandelbrot set side by side, 576i PAL) through the module (and, for an analog signal, an ADC), the other settings at their defaults unless the caption says otherwise, made by `scripts/impairment_stills.py`. A still shows one moment: for effects that come and go (dropouts, clogs, impulses) it is the frame where the effect shows most. Settings with nothing to see in one frame (a slow sway, a frozen picture) have none.

*This file is generated: run `mrvs guide --stills docs/impairments > docs/IMPAIRMENTS.md` after changing a module's help.*

## Modules

- [VHS](#format-vhs) (`format.vhs`)
- [S-VHS](#format-svhs) (`format.svhs`)
- [Video8](#format-video8) (`format.video8`)
- [Hi8](#format-hi8) (`format.hi8`)
- [Betamax](#format-betamax) (`format.betamax`)
- [ED Beta](#format-ed_beta) (`format.ed_beta`)
- [U-matic](#format-umatic) (`format.umatic`)
- [miniDV](#format-minidv) (`format.minidv`)
- [Digital8](#format-digital8) (`format.digital8`)
- [DVCAM](#format-dvcam) (`format.dvcam`)
- [DVCPRO](#format-dvcpro) (`format.dvcpro`)
- [DVCPRO50](#format-dvcpro50) (`format.dvcpro50`)
- [DVCPRO HD](#format-dvcpro_hd) (`format.dvcpro_hd`)
- [DVD-Video](#format-dvd) (`format.dvd`)
- [Video CD](#format-vcd) (`format.vcd`)
- [Super Video CD](#format-svcd) (`format.svcd`)
- [HDV](#format-hdv) (`format.hdv`)
- [RF](#signal-rf) (`signal.rf`)
- [Composite](#signal-composite) (`signal.composite`)
- [S-Video](#signal-svideo) (`signal.svideo`)
- [YPbPr](#signal-ypbpr) (`signal.ypbpr`)
- [RGB](#signal-rgb) (`signal.rgb`)
- [ADC](#convert-adc) (`convert.adc`)
- [A2A](#convert-a2a) (`convert.a2a`)
- [Analog Standards Converter](#convert-standards_converter) (`convert.standards_converter`)
- [Analog Video Source](#input-analog_video) (`input.analog_video`)
- [DAC](#convert-dac) (`convert.dac`)
- [Audio Line](#signal-audio_line) (`signal.audio_line`)

<a id="format-vhs"></a>

## VHS (`format.vhs`)

A VHS deck (IEC 60774) recording its input and playing it back: luma FM-modulated with level-dependent emphasis, chroma heterodyned down to the colour-under carrier with the 90°-per-line phase shift, the tape's head losses, track crosstalk, noise and dropouts, the transport's timing errors, tracking, head wear and clogging, and playback through the crosstalk-cancelling comb, DOC, TBC and noise reduction by deck class. SP, LP and EP on NTSC and PAL-M (525) and PAL, PAL-N and MESECAM (625), the HQ option, up to 10 generations. The sound goes on the linear audio track (mono, or stereo with Dolby B), and on a Hi-Fi deck on FM carriers too (VHS Hi-Fi, stereo), with the output switch between them.

### Dropouts (`dropouts`)

Dropouts per second: specks of oxide missing from the tape, white and black streaks where the RF is lost.

**Looks like:** Short horizontal streaks, white or black, flashing up for one field at a random place. The deck's dropout compensator fills those it detects with the line above, so many show as a short step in the picture instead.

**Cause:** Specks of oxide missing from the tape (shed, scratched off or never coated) and dirt between tape and head: the head loses contact and the FM signal drops out.

*default 2 · typical 0.1–20*

| Value | What you see |
|---|---|
| 0.5 | a streak every couple of seconds: a good tape |
| 2 | a few a second: a used tape |
| 10 | one every few frames: a worn tape |
| 50 | two in most frames: a badly shedding tape |
| 200 | several streaks in every frame |

![Dropouts at 200, with Dropout compensator Off](impairments/format-vhs-dropouts.jpg)
*Dropouts at 200, with Dropout compensator Off.*

### Dropout length (`dropout_length`)

The median dropout's length (they vary about tenfold either way).

**Looks like:** How long the dropouts' streaks are, from specks to bands across several lines.

**Cause:** The size of the flaw: a speck of dust, a scratch, a patch of shed oxide.

*default 15 µs · typical 3–60 µs*

| Value | What you see |
|---|---|
| 3 µs | specks |
| 15 µs | dashes, a quarter of the picture's width |
| 50 µs | streaks the width of the picture |
| 200 µs | bands over several lines |

![Dropout length at 200 µs, with Dropout compensator Off, Dropouts 30](impairments/format-vhs-dropout_length.jpg)
*Dropout length at 200 µs, with Dropout compensator Off, Dropouts 30.*

### Edge damage (`edge_damage`)

Extra dropouts at the tape's edges (the top and bottom of the picture), as a multiple of the dropout rate; on the linear audio track, a slow, uneven loss of treble.

**Looks like:** Dropouts crowding into the top and bottom few lines of the picture, mostly in the overscan a TV hides.

**Cause:** The tape's edges wear first: creased, stretched or chewed by a deck's transport, and rubbed by its guides.

*default 0 × · typical 0–3 ×*

| Value | What you see |
|---|---|
| 0.5 × | a few more at the edges |
| 2 × | the top and bottom lines flicker with streaks |
| 5 × | a chewed edge: streaks in every field there |
| 15 × | the edges a band of streaks |

![Edge damage at 15 ×, with Dropout compensator Off, Dropouts 10](impairments/format-vhs-edge_damage.jpg)
*Edge damage at 15 ×, with Dropout compensator Off, Dropouts 10.*

### Tape noise (`noise`)

Scales the RF noise off the tape (0: none, 1: the format's).

**Looks like:** Grain over the whole picture, moving from field to field, with coloured blotches in flat areas.

**Cause:** The tape's own noise (its oxide's grain) and the playback head and amplifier's: cheap or old tape is noisier, premium grades quieter.

*default 1 · typical 0.5–2 · 0: none*

| Value | What you see |
|---|---|
| 0.5 | a premium tape: cleaner than usual |
| 1 | the format's own grain (more at the slower speeds) |
| 2 | a little grainier |
| 4 | visibly grainy, colour blotches in flat areas |
| 8 | heavy grain, blotchy colour, noisy blacks |

![Tape noise at 8](impairments/format-vhs-noise.jpg)
*Tape noise at 8.*

### Track crosstalk (`crosstalk`)

Scales what the head picks up from the neighbouring tracks (0: none).

**Looks like:** A faint mix of the neighbouring track's picture into this one. The neighbour holds the next lines, so on a still or slow picture it hardly shows; it shows on motion and fine detail, and as colour from the other field where the deck's comb can't cancel it.

**Cause:** The head also reads the neighbouring tracks, which the slower speeds record narrower than the head; the heads' azimuth rejects it well at high frequencies, less at low ones.

*default 1 · typical 0.5–1.5 · 0: none*

| Value | What you see |
|---|---|
| 0.5 | less than the format's |
| 1 | the format's own: invisible on a still picture |
| 2 | still hard to see: faint, on motion |
| 4 | a faint mix of lines on moving detail |

### AFM carrier level (`afm`)

Scales the Hi-Fi audio carriers (1.3–1.8 MHz) recorded deep under the video (1: nominal; less: more hiss, and the sound mutes sooner off track; 0: none). Only with VHS Hi-Fi on.

**Looks like:** A very fine pattern in the luma, about as strong as the tape's grain at most, so it hides in it. In the sound: below 1, more hiss, and it mutes sooner off track.

**Cause:** The FM sound's carriers sit at 1.3–1.8 MHz, below the luma carrier: on the picture's own track (Beta, 8 mm) or recorded deep under it by their own heads (VHS Hi-Fi). What the filters leave of them beats with the luma carrier; a weaker carrier leaves the sound noisier.

*default 1*

| Value | What you see |
|---|---|
| 1 | the format's own: invisible |
| 2 | still invisible |
| 4 | hidden in the grain on a still picture |

### Tracking error (`tracking`)

How far the heads run off their tracks, in track widths: noise grows, and near 1 a band of noise crosses the picture.

**Looks like:** The picture gets noisier as the heads run off their tracks; past halfway, streaks of noise and then a band of snow appear where they read the neighbouring track instead.

**Cause:** A tape recorded on another deck, whose tracks lie a little differently, or the tracking control set wrong; the deck's auto-tracking finds the best spot, not a perfect one.

*default 0 · typical -0.3–0.3*

| Value | What you see |
|---|---|
| 0.3 | no visible change: FM holds the picture until most of the signal is gone |
| 0.7 | a little noisier |
| 0.85 | grainy, streaks in the dark areas |
| 0.9 | snow and torn lines, the colour gone |

![Tracking error at 0.9](impairments/format-vhs-tracking.jpg)
*Tracking error at 0.9.*

### Tracking slant (`tracking_slant`)

How much the tracking error changes from the middle to the top and bottom of the picture (a tape recorded on another deck): one end gets the noise band first.

**Looks like:** The tracking error is worse at the top or the bottom of the picture: that edge gets noisy, or grows a band of noise, before the rest.

**Cause:** A tape recorded on a deck whose head drum or tape guides are set a little differently: its tracks are slanted against the playing deck's path.

*default 0 · typical 0–0.3*

| Value | What you see |
|---|---|
| 0.3 | no visible change on its own |
| 0.6 | on its own, still none: it adds to the tracking error, most at the bottom |
| 0.9 | the colour fading at the bottom |
| 1 | the bottom of the picture washed out and torn |

![Tracking slant at 1](impairments/format-vhs-tracking_slant.jpg)
*Tracking slant at 1.*

### Jitter (`jitter`)

Line-to-line timing jitter of the drum, r.m.s.: wavy verticals without a TBC.

**Looks like:** Vertical edges go ragged: each line sits a little left or right of the next, so verticals shimmer. A TBC takes it out. The colour-under chroma keeps part of it as hue error, so strong jitter streaks the colour from line to line.

**Cause:** The head drum's speed wobbling from line to line (its motor and bearings), and the tape's slip-stick over the drum.

*default 25 ns · typical 5–100 ns*

| Value | What you see |
|---|---|
| 10 ns | straight verticals: a good deck |
| 25 ns | a faint shimmer on verticals: an ordinary deck |
| 100 ns | ragged verticals, thin streaks of wrong colour from line to line (more on NTSC: PAL's delay line hides most) |
| 300 ns | verticals frayed by several pixels, the colour in streaks of wrong hue |

![Jitter at 300 ns](impairments/format-vhs-jitter.jpg)
*Jitter at 300 ns.*

### Wow and flutter (`wow`)

The tape speed's wander as a timing error, peak: slow sideways drift.

**Looks like:** The picture's timing wanders slowly (a few times a second): on a TV the lines follow it, so it mostly shows as a gentle sway or bend; a TBC takes it out.

**Cause:** The tape's speed varying: the capstan and its servo hunting, a worn pinch roller, a stretched or sticky tape.

*default 1 µs · typical 0.2–5 µs*

| Value | What you see |
|---|---|
| 0.5 µs | invisible: a good transport |
| 1 µs | an ordinary deck: hardly visible |
| 5 µs | a slow sway of the picture's edges |
| 20 µs | the picture swaying and bending sideways |

### Head-switch skew (`switch_skew`)

The timing jump at the head switch, at the bottom of the picture.

**Looks like:** At the bottom of the picture, where the heads change, the lines jump sideways and the TV pulls them back over the next lines: a hook or tear at the bottom edge (usually in the overscan).

**Cause:** The two heads' timing differs a little (their positions on the drum, the tape's tension): every field's last lines come from the other head than the rest.

*default 1 µs · typical -5–5 µs*

| Value | What you see |
|---|---|
| -5 µs | the last few lines pulled left |
| 1 µs | an ordinary deck: the last line or two ragged |
| 3 µs | the last few lines pulled right |
| 10 µs | the last few lines torn to the right |

### Head-switch transient (`switch_transient`)

How long the RF is lost while the heads change.

**Looks like:** A short burst of noise on the line where the heads change, near the bottom.

**Cause:** The playback switching from one head to the other: for a moment neither reads the tape cleanly.

*default 0.3 µs · typical 0.1–1 µs*

| Value | What you see |
|---|---|
| 0.3 µs | a speck in the overscan: an ordinary deck |
| 2 µs | a noisy dash at the bottom |
| 5 µs | a noisy line at the bottom |

### Tape tension error (`tension`)

The timing error that builds along each field from a tension mismatch (skew): the top of the picture bends on a TV.

**Looks like:** The timing drifts along each field and jumps back at its start: verticals lean, and bend sharply at the top of the picture (flagging) where a TV catches up.

**Cause:** The tape's tension differing from the recording's (a worn tension band, a stretched tape, another deck): the tracks are read longer or shorter than written.

*default 0 µs · typical -3–3 µs*

| Value | What you see |
|---|---|
| 1 µs | a slight lean |
| 3 µs | the top of the picture bends a little |
| 8 µs | a clear bend at the top |
| 20 µs | the top quarter bent hard sideways |

![Tape tension error at 20 µs](impairments/format-vhs-tension.jpg)
*Tape tension error at 20 µs.*

### Head wear (`head_wear`)

0 new, 1 worn out: the heads lose the high frequencies the equaliser expects (softer, noisier).

**Looks like:** The picture gets softer and noisier: the heads lose the high frequencies, the fine detail and the FM carrier's top.

**Cause:** Thousands of hours of tape running over the heads wear their tips down, widening the gap and the spacing to the tape.

*default 0 · typical 0–0.5*

| Value | What you see |
|---|---|
| 0.1 | no visible change |
| 0.3 | hardly visible: a well-used deck |
| 0.6 | slightly grainier and softer |
| 1 | grainy and soft |

![Head wear at 1](impairments/format-vhs-head_wear.jpg)
*Head wear at 1.*

### Head clog (`clog`)

The share of the time one head is clogged. A clog lasts about half a second, and meanwhile every other field turns to snow.

**Looks like:** Bursts of about half a second in which one head reads almost nothing: every other field is snow and the colour drops out, so the picture flickers in black and white behind a veil of noisy streaks, then clears.

**Cause:** Oxide shed from the tape building up on a head (old or cheap tapes, a dirty deck); it comes and goes, and a head-cleaning tape clears it.

*default 0 · typical 0–0.1*

| Value | What you see |
|---|---|
| 0.01 | a snowy burst about once a minute |
| 0.05 | about every 10 s |
| 0.1 | about every 5 s |
| 0.3 | every couple of seconds: snowy a third of the time |
| 0.7 | mostly snowy, with clear moments |

![Head clog at 0.7](impairments/format-vhs-clog.jpg)
*Head clog at 0.7.*

### Audio ALC (`audio_alc`)

The automatic level control: it rides the record level to hold the loudest peaks a few dB under the track's maximum output level (off: the record level below sets it by hand).

**Looks like:** Every source comes off the tape at about the same loudness, but squashed: the level pumps down on each loud sound and the background breathes back up behind it, and in pauses the hiss and the source's own noise rise until something louder comes along.

**Cause:** The consumer decks had no record level control: a peak-reading ALC turned the level down quickly when the sound got loud and let it back up slowly when it got quiet, so a hot source never overloaded the tape.

*default true*

### Record level (`audio_level`)

The manual record level: a trim ahead of the record chain, 0 dB putting line-up (0 dBu) at the track's reference level.

**Looks like:** Set too hot, the loud passages turn dull and gritty as the tape saturates (the top end goes first, then the peaks distort); set too low, the hiss sits close under the programme.

**Cause:** A manual record level: the operator set it by the deck's meters, and a source much hotter or quieter than line-up wasn't always caught.

*default 0 dB · typical -6–6 dB*

| Value | What you see |
|---|---|
| -12 dB | far too low: hiss over quiet passages |
| -6 dB | a little low: a touch more hiss |
| 0 dB | line-up: peaks well under the tape's maximum |
| 6 dB | hot: loud peaks start to saturate |
| 12 dB | far too hot: dull, distorted peaks |

### Simple mode

Each scale sets a group of the settings above, from 0 (pristine) to 7; `--set NODE.SCALE=LEVEL` on the command line.

**Tape condition** (`tape`): The tape's wear: dropouts, their length, damage at its edges and its noise.

| Level | What you see | Settings |
|---|---|---|
| 0 Pristine | A fresh premium tape: no dropouts, cleaner than usual. | Dropouts 0, Dropout length 5 µs, Edge damage 0 ×, Tape noise 0.5 |
| 1 Fresh | A new tape: a dropout streak every couple of seconds. | Dropouts 0.5, Dropout length 10 µs, Edge damage 0 ×, Tape noise 0.75 |
| 2 Used | A used tape: a few dropouts a second, the format's own grain. | Dropouts 2, Dropout length 15 µs, Edge damage 0 ×, Tape noise 1 |
| 3 Well used | A few streaks a second, some at the top and bottom; a little grainier. | Dropouts 5, Dropout length 20 µs, Edge damage 1 ×, Tape noise 1.5 |
| 4 Worn | A worn tape: a streak every few frames, the edges flickering, grainier. | Dropouts 10, Dropout length 25 µs, Edge damage 2 ×, Tape noise 2 |
| 5 Shedding | A streak in most frames, the edges chewed; visibly grainy. | Dropouts 25, Dropout length 35 µs, Edge damage 4 ×, Tape noise 3 |
| 6 Badly shedding | Two streaks in most frames, some across the picture; blotchy colour. | Dropouts 50, Dropout length 50 µs, Edge damage 8 ×, Tape noise 4 |
| 7 Ruined | Several streaks in every frame, the edges a band of them; heavy grain. | Dropouts 150, Dropout length 80 µs, Edge damage 15 ×, Tape noise 7 |

**Transport** (`transport`): The deck's mechanics: jitter, wow and flutter, head-switch skew, tape tension, tracking and the sound's flutter.

| Level | What you see | Settings |
|---|---|---|
| 0 Studio | A broadcast transport: straight verticals, a steady picture. | Jitter 5 ns, Wow and flutter 0.2 µs, Head-switch skew 0.3 µs, Tape tension error 0 µs, Tracking error 0, Tracking slant 0, Audio flutter 0.05 % |
| 1 Good deck | A good deck: straight verticals, no visible sway. | Jitter 10 ns, Wow and flutter 0.5 µs, Head-switch skew 0.5 µs, Tape tension error 0 µs, Tracking error 0, Tracking slant 0, Audio flutter 0.2 % |
| 2 Ordinary | An ordinary deck: a faint shimmer on verticals, the last line ragged. | Jitter 25 ns, Wow and flutter 1 µs, Head-switch skew 1 µs, Tape tension error 0 µs, Tracking error 0, Tracking slant 0, Audio flutter 0.3 % |
| 3 Tired | Verticals shimmer, a slight lean; the tracking a little off, not yet visible. | Jitter 40 ns, Wow and flutter 2 µs, Head-switch skew 2 µs, Tape tension error 1 µs, Tracking error 0.3, Tracking slant 0.1, Audio flutter 0.5 % |
| 4 Worn | Ragged verticals, a slow sway, the top of the picture bending a little. | Jitter 60 ns, Wow and flutter 4 µs, Head-switch skew 3 µs, Tape tension error 2 µs, Tracking error 0.5, Tracking slant 0.2, Audio flutter 0.8 % |
| 5 Poor | Ragged verticals, a sway, a bend at the top and a band of noise at the bottom. | Jitter 80 ns, Wow and flutter 7 µs, Head-switch skew 5 µs, Tape tension error 4 µs, Tracking error 0.7, Tracking slant 0.3, Audio flutter 1.2 % |
| 6 Bad | Ragged verticals with streaks of wrong colour, a clear bend at the top, the bottom torn. | Jitter 100 ns, Wow and flutter 12 µs, Head-switch skew 8 µs, Tape tension error 8 µs, Tracking error 0.75, Tracking slant 0.35, Audio flutter 2 % |
| 7 Ruined | Frayed verticals, the colour in streaks of wrong hue, bent hard at the top, the bottom third torn. | Jitter 200 ns, Wow and flutter 20 µs, Head-switch skew 12 µs, Tape tension error 15 µs, Tracking error 0.8, Tracking slant 0.4, Audio flutter 3 % |

**Heads** (`heads`): The video heads: their wear, clogging and the crosstalk they pick up.

| Level | What you see | Settings |
|---|---|---|
| 0 New | New heads: nothing to see. | Head wear 0, Head clog 0, Track crosstalk 1 |
| 1 Run in | Run-in heads: no visible change. | Head wear 0.1, Head clog 0, Track crosstalk 1 |
| 2 Well used | A well-used deck: hardly visible. | Head wear 0.3, Head clog 0, Track crosstalk 1 |
| 3 Dirty | A snowy burst about once a minute as a head clogs and clears. | Head wear 0.4, Head clog 0.01, Track crosstalk 1.2 |
| 4 Worn | Slightly grainier and softer; a snowy burst about every 10 s. | Head wear 0.6, Head clog 0.05, Track crosstalk 1.5 |
| 5 Clogging | A snowy, colourless burst about every 5 s. | Head wear 0.7, Head clog 0.1, Track crosstalk 2 |
| 6 Badly clogged | Snowy a third of the time, in bursts every couple of seconds. | Head wear 0.85, Head clog 0.3, Track crosstalk 3 |
| 7 Ruined | Grainy and soft, snowy more often than not. | Head wear 1, Head clog 0.6, Track crosstalk 4 |

### Presets

| Preset | What it recreates |
|---|---|
| Fresh SP tape on a professional deck (`studio_sp`) | A new tape recorded and played at SP on an edit deck with a TBC: about as good as VHS gets, with stereo linear sound (Dolby B) at a manual record level. |
| Home recording, SP (`home_sp`) | An off-air recording at SP on an ordinary home deck: soft, a little noisy, the odd dropout. |
| Home recording, EP (NTSC) (`home_ep`) | A six-hour EP recording on a home deck: noisier and softer, with more crosstalk and dropouts. |
| VHS HQ deck, SP (`hq_sp`) | An SP recording on a better HQ deck: crisper edges and less noise than a plain deck. |
| VHS Hi-Fi deck, SP (`hifi_sp`) | An SP recording on a Hi-Fi HQ home deck: the picture of a good VHS, with near-CD stereo sound from the Hi-Fi carriers (and the faint head-switch buzz under quiet passages). |
| Rental tape (a duplicate, played many times) (`rental`) | A high-street rental: a duplicated copy, played many times on many decks: dropouts, damaged edges, worn heads and a slightly off tracking. |
| Worn EP copy (NTSC) (`worn_ep`) | A copy of an EP recording, worn from use: dropouts everywhere, wobbly verticals, bent top and noisy tracking. |
| Fifth-generation copy (`nth_generation`) | A copy of a copy of a copy, each over composite on a home deck: smeared colour, soft and noisy. |
| Clogging head (`clogged_head`) | A deck with a dirty head: every ten seconds or so, for half a second, every other field turns to snow. |
| Bad tracking (`bad_tracking`) | A tape recorded on another deck, the tracking off: the colour fading down the picture and a band of noise across the bottom. |
| Stretched tape (`stretched_tape`) | A tape stretched by a jam or heat: the picture sways and wobbles, its top bends and the head switch tears at the bottom. |
| Played to death (`played_to_death`) | A tape played hundreds of times on tired decks: shedding oxide, chewed edges, worn heads, crosstalk, noise and off tracking. |
| Camcorder tape (`camcorder`) | A home camcorder's recording (VHS or VHS-C) played on a home deck: the camcorder's small transport leaves more wobble and a bigger head-switch skew. |
| VHS tape on an S-VHS deck (`svhs_deck`) | An SP recording played on a JVC-style S-VHS editing deck: comb Y/C, line TBC, digital noise reduction, out over S-Video. |


<a id="format-svhs"></a>

## S-VHS (`format.svhs`)

An S-VHS deck (IEC 60774-3) recording its input and playing it back: VHS's colour-under chroma, transport and tape damage, with the luma FM carriers raised to 5.4–7.0 MHz (about 5 MHz of luma, over 400 lines) and a sub-emphasis; S-VHS tape or VHS tape (S-VHS ET), S-Video out, the S-VHS decks' comb Y/C split, TBC and digital noise reduction by deck class. SP, LP and EP on NTSC and PAL-M (525) and PAL, PAL-N and MESECAM (625), up to 10 generations. The sound goes on VHS's linear audio track (mono, or stereo with Dolby B) and on VHS Hi-Fi's FM carriers (stereo; on by default), with the output switch between them.

Dropouts, Dropout length, Edge damage, Tape noise, Track crosstalk, AFM carrier level, Tracking error, Tracking slant, Jitter, Wow and flutter, Head-switch skew, Head-switch transient, Tape tension error, Head wear, Head clog, Audio ALC, Record level: as on [VHS](#format-vhs).

### Simple mode

Each scale sets a group of the settings above, from 0 (pristine) to 7; `--set NODE.SCALE=LEVEL` on the command line.

**Tape condition** (`tape`): The tape's wear: dropouts, their length, damage at its edges and its noise.

| Level | What you see | Settings |
|---|---|---|
| 0 Pristine | A fresh premium tape: no dropouts, cleaner than usual. | Dropouts 0, Dropout length 5 µs, Edge damage 0 ×, Tape noise 0.5 |
| 1 Fresh | A new tape: a dropout streak every couple of seconds. | Dropouts 0.5, Dropout length 10 µs, Edge damage 0 ×, Tape noise 0.75 |
| 2 Used | A used tape: a few dropouts a second, the format's own grain. | Dropouts 2, Dropout length 15 µs, Edge damage 0 ×, Tape noise 1 |
| 3 Well used | A few streaks a second, some at the top and bottom; a little grainier. | Dropouts 5, Dropout length 20 µs, Edge damage 1 ×, Tape noise 1.5 |
| 4 Worn | A worn tape: a streak every few frames, the edges flickering, grainier. | Dropouts 10, Dropout length 25 µs, Edge damage 2 ×, Tape noise 2 |
| 5 Shedding | A streak in most frames, the edges chewed; visibly grainy. | Dropouts 25, Dropout length 35 µs, Edge damage 4 ×, Tape noise 3 |
| 6 Badly shedding | Two streaks in most frames, some across the picture; blotchy colour. | Dropouts 50, Dropout length 50 µs, Edge damage 8 ×, Tape noise 4 |
| 7 Ruined | Several streaks in every frame, the edges a band of them; heavy grain. | Dropouts 150, Dropout length 80 µs, Edge damage 15 ×, Tape noise 7 |

**Transport** (`transport`): The deck's mechanics: jitter, wow and flutter, head-switch skew, tape tension, tracking and the sound's flutter.

| Level | What you see | Settings |
|---|---|---|
| 0 Studio | A broadcast transport: straight verticals, a steady picture. | Jitter 5 ns, Wow and flutter 0.2 µs, Head-switch skew 0.3 µs, Tape tension error 0 µs, Tracking error 0, Tracking slant 0, Audio flutter 0.05 % |
| 1 Good deck | A good deck: straight verticals, no visible sway. | Jitter 10 ns, Wow and flutter 0.5 µs, Head-switch skew 0.5 µs, Tape tension error 0 µs, Tracking error 0, Tracking slant 0, Audio flutter 0.2 % |
| 2 Ordinary | An ordinary deck: a faint shimmer on verticals, the last line ragged. | Jitter 25 ns, Wow and flutter 1 µs, Head-switch skew 1 µs, Tape tension error 0 µs, Tracking error 0, Tracking slant 0, Audio flutter 0.3 % |
| 3 Tired | Verticals shimmer, a slight lean; the tracking a little off, not yet visible. | Jitter 40 ns, Wow and flutter 2 µs, Head-switch skew 2 µs, Tape tension error 1 µs, Tracking error 0.3, Tracking slant 0.1, Audio flutter 0.5 % |
| 4 Worn | Ragged verticals, a slow sway, the top of the picture bending a little. | Jitter 60 ns, Wow and flutter 4 µs, Head-switch skew 3 µs, Tape tension error 2 µs, Tracking error 0.5, Tracking slant 0.2, Audio flutter 0.8 % |
| 5 Poor | Ragged verticals, a sway, a bend at the top and a band of noise at the bottom. | Jitter 80 ns, Wow and flutter 7 µs, Head-switch skew 5 µs, Tape tension error 4 µs, Tracking error 0.7, Tracking slant 0.3, Audio flutter 1.2 % |
| 6 Bad | Ragged verticals with streaks of wrong colour, a clear bend at the top, the bottom torn. | Jitter 100 ns, Wow and flutter 12 µs, Head-switch skew 8 µs, Tape tension error 8 µs, Tracking error 0.75, Tracking slant 0.35, Audio flutter 2 % |
| 7 Ruined | Frayed verticals, the colour in streaks of wrong hue, bent hard at the top, the bottom third torn. | Jitter 200 ns, Wow and flutter 20 µs, Head-switch skew 12 µs, Tape tension error 15 µs, Tracking error 0.8, Tracking slant 0.4, Audio flutter 3 % |

**Heads** (`heads`): The video heads: their wear, clogging and the crosstalk they pick up.

| Level | What you see | Settings |
|---|---|---|
| 0 New | New heads: nothing to see. | Head wear 0, Head clog 0, Track crosstalk 1 |
| 1 Run in | Run-in heads: no visible change. | Head wear 0.1, Head clog 0, Track crosstalk 1 |
| 2 Well used | A well-used deck: hardly visible. | Head wear 0.3, Head clog 0, Track crosstalk 1 |
| 3 Dirty | A snowy burst about once a minute as a head clogs and clears. | Head wear 0.4, Head clog 0.01, Track crosstalk 1.2 |
| 4 Worn | Slightly grainier and softer; a snowy burst about every 10 s. | Head wear 0.6, Head clog 0.05, Track crosstalk 1.5 |
| 5 Clogging | A snowy, colourless burst about every 5 s. | Head wear 0.7, Head clog 0.1, Track crosstalk 2 |
| 6 Badly clogged | Snowy a third of the time, in bursts every couple of seconds. | Head wear 0.85, Head clog 0.3, Track crosstalk 3 |
| 7 Ruined | Grainy and soft, snowy more often than not. | Head wear 1, Head clog 0.6, Track crosstalk 4 |

### Presets

| Preset | What it recreates |
|---|---|
| Fresh S-VHS tape on a professional deck (`studio_sp`) | A new S-VHS tape recorded and played at SP on an edit deck with a full TBC and noise reduction: about as good as S-VHS gets, with stereo linear sound (Dolby B) at a manual record level. |
| Home S-VHS recording, SP (`home_sp`) | An SP recording on a home S-VHS deck, out over S-Video: sharper than VHS, with VHS's colour. |
| S-VHS editing deck with TBC and NR, SP (`jvc_deck`) | A JVC-style S-VHS editing deck: 2H comb, line TBC and digital noise reduction. |
| S-VHS ET (on VHS tape), SP (`et`) | S-VHS recorded on an ordinary VHS tape: the detail is there, with more noise and dropouts and a lower white clip. |
| Home S-VHS recording, EP (NTSC) (`home_ep`) | A six-hour EP recording on S-VHS: noisier, with more crosstalk and dropouts. |
| S-VHS-C camcorder tape (`camcorder`) | An S-VHS-C camcorder's recording played on a home S-VHS deck: the camcorder's small transport leaves more wobble and a bigger head-switch skew. |
| Second-generation edit over S-Video (`edit_dub`) | An edit master copied once deck to deck over S-Video on S-VHS editing decks. |


<a id="format-video8"></a>

## Video8 (`format.video8`)

A Video8 deck or camcorder (IEC 60843) recording its input and playing it back: luma FM-modulated at 4.2–5.4 MHz (about 3 MHz of luma), chroma under at about 743 kHz (NTSC) or 732 kHz (PAL) with the line-by-line phase scheme that lets the comb cancel the neighbouring track's colour, the tape's head losses, crosstalk, noise and dropouts on MP or ME tape, the transport's timing errors, head wear and clogging, and playback through the comb, DOC, TBC and noise reduction by deck class, on a Video8 deck or a Hi8 deck (S-Video out). SP and LP on NTSC (525) and PAL (625), up to 10 generations. The sound is AFM: FM carriers under the luma (mono, or stereo), muting where the carrier is lost.

### AFM carrier level (`afm`)

Scales the AFM audio carriers (1.5 MHz, and 1.7 MHz for stereo) recorded under the luma FM (1: nominal; more: a deck recording them too hot, leaking into the picture; less: more hiss, and the sound mutes sooner; 0: none).

**Looks like:** A very fine pattern in the luma, about as strong as the tape's grain at most, so it hides in it. In the sound: below 1, more hiss, and it mutes sooner off track.

**Cause:** The FM sound's carriers sit at 1.3–1.8 MHz, below the luma carrier: on the picture's own track (Beta, 8 mm) or recorded deep under it by their own heads (VHS Hi-Fi). What the filters leave of them beats with the luma carrier; a weaker carrier leaves the sound noisier.

*default 1*

| Value | What you see |
|---|---|
| 1 | the format's own: invisible |
| 2 | still invisible |
| 4 | hidden in the grain on a still picture |

![AFM carrier level at 4](impairments/format-video8-afm.jpg)
*AFM carrier level at 4.*

### ATF pilot level (`atf`)

Scales the ATF tracking pilots (101–163 kHz, one per track) recorded under the colour (1: nominal; more: a deck recording them too hot; 0: none). The playback chroma band-pass takes them out, so even too hot they hardly show.

**Looks like:** Nothing to speak of: at most a trace of fine diagonal colour stripes, far below the tape's colour noise.

**Cause:** The tracking pilots are recorded on the same track as the picture, below the colour-under; the playback chroma band-pass takes them out before the colour is converted up, and what it leaves comes out as colour.

*default 1*

| Value | What you see |
|---|---|
| 1 | the format's own: invisible |
| 2 | still invisible |
| 4 | invisible on a still picture |

![ATF pilot level at 4](impairments/format-video8-atf.jpg)
*ATF pilot level at 4.*

### Tracking error (`tracking`)

How far the heads run off their tracks, in track widths: noise grows, and near 1 a band of noise crosses the picture. 8 mm decks hold the track with ATF pilots, so any error here is the servo losing its lock.

**Looks like:** The picture gets noisier as the heads run off their tracks; past halfway, streaks of noise and then a band of snow appear where they read the neighbouring track instead.

**Cause:** A tape recorded on another deck, whose tracks lie a little differently, or the tracking control set wrong; the deck's auto-tracking finds the best spot, not a perfect one.

*default 0 · typical -0.3–0.3*

| Value | What you see |
|---|---|
| 0.3 | no visible change: FM holds the picture until most of the signal is gone |
| 0.7 | a little noisier |
| 0.85 | grainy, streaks in the dark areas |
| 0.9 | snow and torn lines, the colour gone |

![Tracking error at 0.9](impairments/format-video8-tracking.jpg)
*Tracking error at 0.9.*

Dropouts, Dropout length, Edge damage, Tape noise, Track crosstalk, Tracking slant, Jitter, Wow and flutter, Head-switch skew, Head-switch transient, Tape tension error, Head wear, Head clog, Audio ALC, Record level: as on [VHS](#format-vhs).

### Simple mode

Each scale sets a group of the settings above, from 0 (pristine) to 7; `--set NODE.SCALE=LEVEL` on the command line.

**Tape condition** (`tape`): The tape's wear: dropouts, their length, damage at its edges and its noise.

| Level | What you see | Settings |
|---|---|---|
| 0 Pristine | A fresh premium tape: no dropouts, cleaner than usual. | Dropouts 0, Dropout length 5 µs, Edge damage 0 ×, Tape noise 0.5 |
| 1 Fresh | A new tape: a dropout streak every couple of seconds. | Dropouts 0.5, Dropout length 10 µs, Edge damage 0 ×, Tape noise 0.75 |
| 2 Used | A used tape: a few dropouts a second, the format's own grain. | Dropouts 2, Dropout length 15 µs, Edge damage 0 ×, Tape noise 1 |
| 3 Well used | A few streaks a second, some at the top and bottom; a little grainier. | Dropouts 5, Dropout length 20 µs, Edge damage 1 ×, Tape noise 1.5 |
| 4 Worn | A worn tape: a streak every few frames, the edges flickering, grainier. | Dropouts 10, Dropout length 25 µs, Edge damage 2 ×, Tape noise 2 |
| 5 Shedding | A streak in most frames, the edges chewed; visibly grainy. | Dropouts 25, Dropout length 35 µs, Edge damage 4 ×, Tape noise 3 |
| 6 Badly shedding | Two streaks in most frames, some across the picture; blotchy colour. | Dropouts 50, Dropout length 50 µs, Edge damage 8 ×, Tape noise 4 |
| 7 Ruined | Several streaks in every frame, the edges a band of them; heavy grain. | Dropouts 150, Dropout length 80 µs, Edge damage 15 ×, Tape noise 7 |

**Transport** (`transport`): The deck's mechanics: jitter, wow and flutter, head-switch skew, tape tension and tracking.

| Level | What you see | Settings |
|---|---|---|
| 0 Studio | A broadcast transport: straight verticals, a steady picture. | Jitter 5 ns, Wow and flutter 0.2 µs, Head-switch skew 0.3 µs, Tape tension error 0 µs, Tracking error 0, Tracking slant 0 |
| 1 Good deck | A good deck: straight verticals, no visible sway. | Jitter 10 ns, Wow and flutter 0.5 µs, Head-switch skew 0.5 µs, Tape tension error 0 µs, Tracking error 0, Tracking slant 0 |
| 2 Ordinary | An ordinary deck: a faint shimmer on verticals, the last line ragged. | Jitter 25 ns, Wow and flutter 1 µs, Head-switch skew 1 µs, Tape tension error 0 µs, Tracking error 0, Tracking slant 0 |
| 3 Tired | Verticals shimmer, a slight lean; the tracking a little off, not yet visible. | Jitter 40 ns, Wow and flutter 2 µs, Head-switch skew 2 µs, Tape tension error 1 µs, Tracking error 0.3, Tracking slant 0.1 |
| 4 Worn | Ragged verticals, a slow sway, the top of the picture bending a little. | Jitter 60 ns, Wow and flutter 4 µs, Head-switch skew 3 µs, Tape tension error 2 µs, Tracking error 0.5, Tracking slant 0.2 |
| 5 Poor | Ragged verticals, a sway, a bend at the top and a band of noise at the bottom. | Jitter 80 ns, Wow and flutter 7 µs, Head-switch skew 5 µs, Tape tension error 4 µs, Tracking error 0.7, Tracking slant 0.3 |
| 6 Bad | Ragged verticals with streaks of wrong colour, a clear bend at the top, the bottom torn. | Jitter 100 ns, Wow and flutter 12 µs, Head-switch skew 8 µs, Tape tension error 8 µs, Tracking error 0.75, Tracking slant 0.35 |
| 7 Ruined | Frayed verticals, the colour in streaks of wrong hue, bent hard at the top, the bottom third torn. | Jitter 200 ns, Wow and flutter 20 µs, Head-switch skew 12 µs, Tape tension error 15 µs, Tracking error 0.8, Tracking slant 0.4 |

**Heads** (`heads`): The video heads: their wear, clogging and the crosstalk they pick up.

| Level | What you see | Settings |
|---|---|---|
| 0 New | New heads: nothing to see. | Head wear 0, Head clog 0, Track crosstalk 1 |
| 1 Run in | Run-in heads: no visible change. | Head wear 0.1, Head clog 0, Track crosstalk 1 |
| 2 Well used | A well-used deck: hardly visible. | Head wear 0.3, Head clog 0, Track crosstalk 1 |
| 3 Dirty | A snowy burst about once a minute as a head clogs and clears. | Head wear 0.4, Head clog 0.01, Track crosstalk 1.2 |
| 4 Worn | Slightly grainier and softer; a snowy burst about every 10 s. | Head wear 0.6, Head clog 0.05, Track crosstalk 1.5 |
| 5 Clogging | A snowy, colourless burst about every 5 s. | Head wear 0.7, Head clog 0.1, Track crosstalk 2 |
| 6 Badly clogged | Snowy a third of the time, in bursts every couple of seconds. | Head wear 0.85, Head clog 0.3, Track crosstalk 3 |
| 7 Ruined | Grainy and soft, snowy more often than not. | Head wear 1, Head clog 0.6, Track crosstalk 4 |

### Presets

| Preset | What it recreates |
|---|---|
| Home camcorder, SP (`camcorder_sp`) | A Handycam recording at SP played back on the camcorder: soft and a little noisy, with the small transport's wobble. |
| Home camcorder, LP (`camcorder_lp`) | A long-play camcorder recording: noisier and softer, with more crosstalk. |
| Old, worn tape (`old_tape`) | A family tape from the attic, played many times: dropouts, worn edges and heads, a wobbly transport. |
| Video8 tape on a Hi8 deck (`hi8_deck`) | An SP recording played on an EV-S9000-class Hi8 deck: comb Y/C, line TBC, digital noise reduction, out over S-Video. |
| Copy to another Video8 tape (`dub`) | A camcorder tape copied once over composite to another Video8 deck: the colour smears and the noise builds. |


<a id="format-hi8"></a>

## Hi8 (`format.hi8`)

A Hi8 deck or camcorder (IEC 60843) recording its input and playing it back: Video8's colour-under chroma, transport and tape damage, with the luma FM carriers raised to 5.7–7.7 MHz (about 5 MHz of luma, over 400 lines); MP or ME tape, S-Video out, the Hi8 decks' comb Y/C split, TBC and digital noise reduction by deck class. SP and LP on NTSC (525) and PAL (625), up to 10 generations. The sound is AFM: FM carriers under the luma (stereo, or mono), muting where the carrier is lost.

Dropouts, Dropout length, Edge damage, Tape noise, Track crosstalk, Tracking slant, Jitter, Wow and flutter, Head-switch skew, Head-switch transient, Tape tension error, Head wear, Head clog, Audio ALC, Record level: as on [VHS](#format-vhs).

AFM carrier level, ATF pilot level, Tracking error: as on [Video8](#format-video8).

### Simple mode

Each scale sets a group of the settings above, from 0 (pristine) to 7; `--set NODE.SCALE=LEVEL` on the command line.

**Tape condition** (`tape`): The tape's wear: dropouts, their length, damage at its edges and its noise.

| Level | What you see | Settings |
|---|---|---|
| 0 Pristine | A fresh premium tape: no dropouts, cleaner than usual. | Dropouts 0, Dropout length 5 µs, Edge damage 0 ×, Tape noise 0.5 |
| 1 Fresh | A new tape: a dropout streak every couple of seconds. | Dropouts 0.5, Dropout length 10 µs, Edge damage 0 ×, Tape noise 0.75 |
| 2 Used | A used tape: a few dropouts a second, the format's own grain. | Dropouts 2, Dropout length 15 µs, Edge damage 0 ×, Tape noise 1 |
| 3 Well used | A few streaks a second, some at the top and bottom; a little grainier. | Dropouts 5, Dropout length 20 µs, Edge damage 1 ×, Tape noise 1.5 |
| 4 Worn | A worn tape: a streak every few frames, the edges flickering, grainier. | Dropouts 10, Dropout length 25 µs, Edge damage 2 ×, Tape noise 2 |
| 5 Shedding | A streak in most frames, the edges chewed; visibly grainy. | Dropouts 25, Dropout length 35 µs, Edge damage 4 ×, Tape noise 3 |
| 6 Badly shedding | Two streaks in most frames, some across the picture; blotchy colour. | Dropouts 50, Dropout length 50 µs, Edge damage 8 ×, Tape noise 4 |
| 7 Ruined | Several streaks in every frame, the edges a band of them; heavy grain. | Dropouts 150, Dropout length 80 µs, Edge damage 15 ×, Tape noise 7 |

**Transport** (`transport`): The deck's mechanics: jitter, wow and flutter, head-switch skew, tape tension and tracking.

| Level | What you see | Settings |
|---|---|---|
| 0 Studio | A broadcast transport: straight verticals, a steady picture. | Jitter 5 ns, Wow and flutter 0.2 µs, Head-switch skew 0.3 µs, Tape tension error 0 µs, Tracking error 0, Tracking slant 0 |
| 1 Good deck | A good deck: straight verticals, no visible sway. | Jitter 10 ns, Wow and flutter 0.5 µs, Head-switch skew 0.5 µs, Tape tension error 0 µs, Tracking error 0, Tracking slant 0 |
| 2 Ordinary | An ordinary deck: a faint shimmer on verticals, the last line ragged. | Jitter 25 ns, Wow and flutter 1 µs, Head-switch skew 1 µs, Tape tension error 0 µs, Tracking error 0, Tracking slant 0 |
| 3 Tired | Verticals shimmer, a slight lean; the tracking a little off, not yet visible. | Jitter 40 ns, Wow and flutter 2 µs, Head-switch skew 2 µs, Tape tension error 1 µs, Tracking error 0.3, Tracking slant 0.1 |
| 4 Worn | Ragged verticals, a slow sway, the top of the picture bending a little. | Jitter 60 ns, Wow and flutter 4 µs, Head-switch skew 3 µs, Tape tension error 2 µs, Tracking error 0.5, Tracking slant 0.2 |
| 5 Poor | Ragged verticals, a sway, a bend at the top and a band of noise at the bottom. | Jitter 80 ns, Wow and flutter 7 µs, Head-switch skew 5 µs, Tape tension error 4 µs, Tracking error 0.7, Tracking slant 0.3 |
| 6 Bad | Ragged verticals with streaks of wrong colour, a clear bend at the top, the bottom torn. | Jitter 100 ns, Wow and flutter 12 µs, Head-switch skew 8 µs, Tape tension error 8 µs, Tracking error 0.75, Tracking slant 0.35 |
| 7 Ruined | Frayed verticals, the colour in streaks of wrong hue, bent hard at the top, the bottom third torn. | Jitter 200 ns, Wow and flutter 20 µs, Head-switch skew 12 µs, Tape tension error 15 µs, Tracking error 0.8, Tracking slant 0.4 |

**Heads** (`heads`): The video heads: their wear, clogging and the crosstalk they pick up.

| Level | What you see | Settings |
|---|---|---|
| 0 New | New heads: nothing to see. | Head wear 0, Head clog 0, Track crosstalk 1 |
| 1 Run in | Run-in heads: no visible change. | Head wear 0.1, Head clog 0, Track crosstalk 1 |
| 2 Well used | A well-used deck: hardly visible. | Head wear 0.3, Head clog 0, Track crosstalk 1 |
| 3 Dirty | A snowy burst about once a minute as a head clogs and clears. | Head wear 0.4, Head clog 0.01, Track crosstalk 1.2 |
| 4 Worn | Slightly grainier and softer; a snowy burst about every 10 s. | Head wear 0.6, Head clog 0.05, Track crosstalk 1.5 |
| 5 Clogging | A snowy, colourless burst about every 5 s. | Head wear 0.7, Head clog 0.1, Track crosstalk 2 |
| 6 Badly clogged | Snowy a third of the time, in bursts every couple of seconds. | Head wear 0.85, Head clog 0.3, Track crosstalk 3 |
| 7 Ruined | Grainy and soft, snowy more often than not. | Head wear 1, Head clog 0.6, Track crosstalk 4 |

### Presets

| Preset | What it recreates |
|---|---|
| Hi8 ME on a professional deck (`pro_me`) | A fresh ME tape recorded and played at SP on an EVO-9850-class edit deck with a full TBC: about as good as Hi8 gets. |
| Hi8 camcorder, MP tape (`camcorder_mp`) | A Hi8 Handycam recording at SP on MP tape, played on the camcorder over S-Video: sharper than Video8, with its wobble. |
| Aged ME tape (`aged_me`) | An ME tape twenty years on: its thin coating shedding, dropouts everywhere. |
| Hi8 camcorder, LP (`camcorder_lp`) | A long-play Hi8 recording: noisier, with more crosstalk. |
| Second-generation edit over S-Video (`edit_dub`) | An edit master copied once deck to deck over S-Video on Hi8 editing decks. |


<a id="format-betamax"></a>

## Betamax (`format.betamax`)

A Betamax deck recording its input and playing it back: luma FM-modulated at 3.6–4.8 MHz (NTSC; 3.8–5.2 MHz on PAL and Beta Hi-Fi decks, 4.75–6.15 MHz on SuperBeta; about 3 MHz of luma), chroma under at about 688 kHz with the line-by-line phase scheme ("PI" on NTSC, a track offset on PAL) that lets the comb cancel the neighbouring track's colour, the tape's head losses, crosstalk, noise and dropouts, the transport's timing errors, head wear and clogging, and playback through the comb, DOC, TBC and noise reduction by deck class. Beta I, II and III on NTSC (525), Beta on PAL (625), up to 10 generations; an ED Beta deck plays the tape with S-Video out. The sound goes on the linear audio track (mono, or stereo with Dolby B), and on a Beta Hi-Fi deck on FM carriers too (stereo), with the output switch between them.

### AFM carrier level (`afm`)

Scales the Beta Hi-Fi deck's AFM audio carriers (1.38–1.83 MHz) recorded under the luma FM (1: nominal; more: a deck recording them too hot, leaking into the picture; less: more hiss, and the sound mutes sooner; 0: none). Only with Beta Hi-Fi on.

**Looks like:** A very fine pattern in the luma, about as strong as the tape's grain at most, so it hides in it. In the sound: below 1, more hiss, and it mutes sooner off track.

**Cause:** The FM sound's carriers sit at 1.3–1.8 MHz, below the luma carrier: on the picture's own track (Beta, 8 mm) or recorded deep under it by their own heads (VHS Hi-Fi). What the filters leave of them beats with the luma carrier; a weaker carrier leaves the sound noisier.

*default 1*

| Value | What you see |
|---|---|
| 1 | the format's own: invisible |
| 2 | still invisible |
| 4 | hidden in the grain on a still picture |

![AFM carrier level at 4, with Beta Hi-Fi deck true](impairments/format-betamax-afm.jpg)
*AFM carrier level at 4, with Beta Hi-Fi deck true.*

Dropouts, Dropout length, Edge damage, Tape noise, Track crosstalk, Tracking error, Tracking slant, Jitter, Wow and flutter, Head-switch skew, Head-switch transient, Tape tension error, Head wear, Head clog, Audio ALC, Record level: as on [VHS](#format-vhs).

### Simple mode

Each scale sets a group of the settings above, from 0 (pristine) to 7; `--set NODE.SCALE=LEVEL` on the command line.

**Tape condition** (`tape`): The tape's wear: dropouts, their length, damage at its edges and its noise.

| Level | What you see | Settings |
|---|---|---|
| 0 Pristine | A fresh premium tape: no dropouts, cleaner than usual. | Dropouts 0, Dropout length 5 µs, Edge damage 0 ×, Tape noise 0.5 |
| 1 Fresh | A new tape: a dropout streak every couple of seconds. | Dropouts 0.5, Dropout length 10 µs, Edge damage 0 ×, Tape noise 0.75 |
| 2 Used | A used tape: a few dropouts a second, the format's own grain. | Dropouts 2, Dropout length 15 µs, Edge damage 0 ×, Tape noise 1 |
| 3 Well used | A few streaks a second, some at the top and bottom; a little grainier. | Dropouts 5, Dropout length 20 µs, Edge damage 1 ×, Tape noise 1.5 |
| 4 Worn | A worn tape: a streak every few frames, the edges flickering, grainier. | Dropouts 10, Dropout length 25 µs, Edge damage 2 ×, Tape noise 2 |
| 5 Shedding | A streak in most frames, the edges chewed; visibly grainy. | Dropouts 25, Dropout length 35 µs, Edge damage 4 ×, Tape noise 3 |
| 6 Badly shedding | Two streaks in most frames, some across the picture; blotchy colour. | Dropouts 50, Dropout length 50 µs, Edge damage 8 ×, Tape noise 4 |
| 7 Ruined | Several streaks in every frame, the edges a band of them; heavy grain. | Dropouts 150, Dropout length 80 µs, Edge damage 15 ×, Tape noise 7 |

**Transport** (`transport`): The deck's mechanics: jitter, wow and flutter, head-switch skew, tape tension, tracking and the sound's flutter.

| Level | What you see | Settings |
|---|---|---|
| 0 Studio | A broadcast transport: straight verticals, a steady picture. | Jitter 5 ns, Wow and flutter 0.2 µs, Head-switch skew 0.3 µs, Tape tension error 0 µs, Tracking error 0, Tracking slant 0, Audio flutter 0.05 % |
| 1 Good deck | A good deck: straight verticals, no visible sway. | Jitter 10 ns, Wow and flutter 0.5 µs, Head-switch skew 0.5 µs, Tape tension error 0 µs, Tracking error 0, Tracking slant 0, Audio flutter 0.2 % |
| 2 Ordinary | An ordinary deck: a faint shimmer on verticals, the last line ragged. | Jitter 25 ns, Wow and flutter 1 µs, Head-switch skew 1 µs, Tape tension error 0 µs, Tracking error 0, Tracking slant 0, Audio flutter 0.3 % |
| 3 Tired | Verticals shimmer, a slight lean; the tracking a little off, not yet visible. | Jitter 40 ns, Wow and flutter 2 µs, Head-switch skew 2 µs, Tape tension error 1 µs, Tracking error 0.3, Tracking slant 0.1, Audio flutter 0.5 % |
| 4 Worn | Ragged verticals, a slow sway, the top of the picture bending a little. | Jitter 60 ns, Wow and flutter 4 µs, Head-switch skew 3 µs, Tape tension error 2 µs, Tracking error 0.5, Tracking slant 0.2, Audio flutter 0.8 % |
| 5 Poor | Ragged verticals, a sway, a bend at the top and a band of noise at the bottom. | Jitter 80 ns, Wow and flutter 7 µs, Head-switch skew 5 µs, Tape tension error 4 µs, Tracking error 0.7, Tracking slant 0.3, Audio flutter 1.2 % |
| 6 Bad | Ragged verticals with streaks of wrong colour, a clear bend at the top, the bottom torn. | Jitter 100 ns, Wow and flutter 12 µs, Head-switch skew 8 µs, Tape tension error 8 µs, Tracking error 0.75, Tracking slant 0.35, Audio flutter 2 % |
| 7 Ruined | Frayed verticals, the colour in streaks of wrong hue, bent hard at the top, the bottom third torn. | Jitter 200 ns, Wow and flutter 20 µs, Head-switch skew 12 µs, Tape tension error 15 µs, Tracking error 0.8, Tracking slant 0.4, Audio flutter 3 % |

**Heads** (`heads`): The video heads: their wear, clogging and the crosstalk they pick up.

| Level | What you see | Settings |
|---|---|---|
| 0 New | New heads: nothing to see. | Head wear 0, Head clog 0, Track crosstalk 1 |
| 1 Run in | Run-in heads: no visible change. | Head wear 0.1, Head clog 0, Track crosstalk 1 |
| 2 Well used | A well-used deck: hardly visible. | Head wear 0.3, Head clog 0, Track crosstalk 1 |
| 3 Dirty | A snowy burst about once a minute as a head clogs and clears. | Head wear 0.4, Head clog 0.01, Track crosstalk 1.2 |
| 4 Worn | Slightly grainier and softer; a snowy burst about every 10 s. | Head wear 0.6, Head clog 0.05, Track crosstalk 1.5 |
| 5 Clogging | A snowy, colourless burst about every 5 s. | Head wear 0.7, Head clog 0.1, Track crosstalk 2 |
| 6 Badly clogged | Snowy a third of the time, in bursts every couple of seconds. | Head wear 0.85, Head clog 0.3, Track crosstalk 3 |
| 7 Ruined | Grainy and soft, snowy more often than not. | Head wear 1, Head clog 0.6, Track crosstalk 4 |

### Presets

| Preset | What it recreates |
|---|---|
| Home deck, Beta II (`home_beta2`) | A family's Betamax deck recording at Beta II: a little cleaner than VHS at SP. |
| Long play, Beta III (`beta3`) | A Beta III recording: noisier and softer, with more crosstalk. Needs a 525-line (NTSC) input: PAL Betamax had one speed. |
| SuperBeta Hi-Fi at Beta I (`superbeta_hifi`) | An enthusiast's "Beta Is" recording (NTSC): SuperBeta's raised carrier at the fastest speed on a Beta Hi-Fi deck, the best home Betamax picture. Needs a 525-line (NTSC) input: PAL had neither Beta I nor SuperBeta. |
| Old, worn tape (`old_tape`) | A Betamax tape from the attic, played many times: dropouts, worn edges and heads, a wobbly transport. |
| Copy to another Betamax deck (`dub`) | A Beta II tape copied once over composite to another Betamax deck: the colour smears and the noise builds. |


<a id="format-ed_beta"></a>

## ED Beta (`format.ed_beta`)

An ED Beta deck (Sony, 1988) recording its input and playing it back: Betamax's colour-under chroma, transport and Hi-Fi carriers, with the luma FM raised to 6.8–9.3 MHz on metal tape (about 5.8 MHz of luma, some 460 lines); S-Video out, the ED Beta decks' comb Y/C split, TBC and digital noise reduction by deck class. Beta I and Beta II speeds on NTSC (525; 625 lines are hypothetical), up to 10 generations. Few ED Beta recordings have been measured: its figures are uncertain. The sound goes on Betamax's linear audio track (mono, or stereo with Dolby B) and on Beta Hi-Fi's FM carriers (stereo), with the output switch between them.

### AFM carrier level (`afm`)

Scales the Beta Hi-Fi AFM audio carriers (1.38–1.83 MHz) every ED Beta deck recorded under the luma FM (1: nominal; more: a deck recording them too hot, leaking into the picture; less: more hiss, and the sound mutes sooner; 0: none).

**Looks like:** A very fine pattern in the luma, about as strong as the tape's grain at most, so it hides in it. In the sound: below 1, more hiss, and it mutes sooner off track.

**Cause:** The FM sound's carriers sit at 1.3–1.8 MHz, below the luma carrier: on the picture's own track (Beta, 8 mm) or recorded deep under it by their own heads (VHS Hi-Fi). What the filters leave of them beats with the luma carrier; a weaker carrier leaves the sound noisier.

*default 1*

| Value | What you see |
|---|---|
| 1 | the format's own: invisible |
| 2 | still invisible |
| 4 | hidden in the grain on a still picture |

![AFM carrier level at 4](impairments/format-ed_beta-afm.jpg)
*AFM carrier level at 4.*

Dropouts, Dropout length, Edge damage, Tape noise, Track crosstalk, Tracking error, Tracking slant, Jitter, Wow and flutter, Head-switch skew, Head-switch transient, Tape tension error, Head wear, Head clog, Audio ALC, Record level: as on [VHS](#format-vhs).

### Simple mode

Each scale sets a group of the settings above, from 0 (pristine) to 7; `--set NODE.SCALE=LEVEL` on the command line.

**Tape condition** (`tape`): The tape's wear: dropouts, their length, damage at its edges and its noise.

| Level | What you see | Settings |
|---|---|---|
| 0 Pristine | A fresh premium tape: no dropouts, cleaner than usual. | Dropouts 0, Dropout length 5 µs, Edge damage 0 ×, Tape noise 0.5 |
| 1 Fresh | A new tape: a dropout streak every couple of seconds. | Dropouts 0.5, Dropout length 10 µs, Edge damage 0 ×, Tape noise 0.75 |
| 2 Used | A used tape: a few dropouts a second, the format's own grain. | Dropouts 2, Dropout length 15 µs, Edge damage 0 ×, Tape noise 1 |
| 3 Well used | A few streaks a second, some at the top and bottom; a little grainier. | Dropouts 5, Dropout length 20 µs, Edge damage 1 ×, Tape noise 1.5 |
| 4 Worn | A worn tape: a streak every few frames, the edges flickering, grainier. | Dropouts 10, Dropout length 25 µs, Edge damage 2 ×, Tape noise 2 |
| 5 Shedding | A streak in most frames, the edges chewed; visibly grainy. | Dropouts 25, Dropout length 35 µs, Edge damage 4 ×, Tape noise 3 |
| 6 Badly shedding | Two streaks in most frames, some across the picture; blotchy colour. | Dropouts 50, Dropout length 50 µs, Edge damage 8 ×, Tape noise 4 |
| 7 Ruined | Several streaks in every frame, the edges a band of them; heavy grain. | Dropouts 150, Dropout length 80 µs, Edge damage 15 ×, Tape noise 7 |

**Transport** (`transport`): The deck's mechanics: jitter, wow and flutter, head-switch skew, tape tension, tracking and the sound's flutter.

| Level | What you see | Settings |
|---|---|---|
| 0 Studio | A broadcast transport: straight verticals, a steady picture. | Jitter 5 ns, Wow and flutter 0.2 µs, Head-switch skew 0.3 µs, Tape tension error 0 µs, Tracking error 0, Tracking slant 0, Audio flutter 0.05 % |
| 1 Good deck | A good deck: straight verticals, no visible sway. | Jitter 10 ns, Wow and flutter 0.5 µs, Head-switch skew 0.5 µs, Tape tension error 0 µs, Tracking error 0, Tracking slant 0, Audio flutter 0.2 % |
| 2 Ordinary | An ordinary deck: a faint shimmer on verticals, the last line ragged. | Jitter 25 ns, Wow and flutter 1 µs, Head-switch skew 1 µs, Tape tension error 0 µs, Tracking error 0, Tracking slant 0, Audio flutter 0.3 % |
| 3 Tired | Verticals shimmer, a slight lean; the tracking a little off, not yet visible. | Jitter 40 ns, Wow and flutter 2 µs, Head-switch skew 2 µs, Tape tension error 1 µs, Tracking error 0.3, Tracking slant 0.1, Audio flutter 0.5 % |
| 4 Worn | Ragged verticals, a slow sway, the top of the picture bending a little. | Jitter 60 ns, Wow and flutter 4 µs, Head-switch skew 3 µs, Tape tension error 2 µs, Tracking error 0.5, Tracking slant 0.2, Audio flutter 0.8 % |
| 5 Poor | Ragged verticals, a sway, a bend at the top and a band of noise at the bottom. | Jitter 80 ns, Wow and flutter 7 µs, Head-switch skew 5 µs, Tape tension error 4 µs, Tracking error 0.7, Tracking slant 0.3, Audio flutter 1.2 % |
| 6 Bad | Ragged verticals with streaks of wrong colour, a clear bend at the top, the bottom torn. | Jitter 100 ns, Wow and flutter 12 µs, Head-switch skew 8 µs, Tape tension error 8 µs, Tracking error 0.75, Tracking slant 0.35, Audio flutter 2 % |
| 7 Ruined | Frayed verticals, the colour in streaks of wrong hue, bent hard at the top, the bottom third torn. | Jitter 200 ns, Wow and flutter 20 µs, Head-switch skew 12 µs, Tape tension error 15 µs, Tracking error 0.8, Tracking slant 0.4, Audio flutter 3 % |

**Heads** (`heads`): The video heads: their wear, clogging and the crosstalk they pick up.

| Level | What you see | Settings |
|---|---|---|
| 0 New | New heads: nothing to see. | Head wear 0, Head clog 0, Track crosstalk 1 |
| 1 Run in | Run-in heads: no visible change. | Head wear 0.1, Head clog 0, Track crosstalk 1 |
| 2 Well used | A well-used deck: hardly visible. | Head wear 0.3, Head clog 0, Track crosstalk 1 |
| 3 Dirty | A snowy burst about once a minute as a head clogs and clears. | Head wear 0.4, Head clog 0.01, Track crosstalk 1.2 |
| 4 Worn | Slightly grainier and softer; a snowy burst about every 10 s. | Head wear 0.6, Head clog 0.05, Track crosstalk 1.5 |
| 5 Clogging | A snowy, colourless burst about every 5 s. | Head wear 0.7, Head clog 0.1, Track crosstalk 2 |
| 6 Badly clogged | Snowy a third of the time, in bursts every couple of seconds. | Head wear 0.85, Head clog 0.3, Track crosstalk 3 |
| 7 Ruined | Grainy and soft, snowy more often than not. | Head wear 1, Head clog 0.6, Track crosstalk 4 |

### Presets

| Preset | What it recreates |
|---|---|
| ED Beta at Beta I, EDV-9000 class (`beta1_prosumer`) | An enthusiast's ED Beta recording at the faster speed on an EDV-9000-class deck with a line TBC: about as good as home analog tape got. |
| ED Beta at Beta II (`beta2`) | An ED Beta recording at the usual speed, played over S-Video. |
| Aged metal tape (`aged_metal`) | An ED Beta metal tape from the late 1980s, played many times: dropouts, worn edges, worn heads. |
| Second-generation edit over S-Video (`edit_dub`) | An edit master copied once deck to deck over S-Video on ED Beta decks. |


<a id="format-umatic"></a>

## U-matic (`format.umatic`)

A U-matic deck recording its input and playing it back: luma FM-modulated at 3.8–5.4 MHz on Low Band (4.8–6.4 MHz on High Band, 5.6–7.2 MHz on SP; about 3.2 MHz of luma on Low Band, 4.2 MHz on the others), chroma under at about 688 kHz (924 kHz on PAL High Band and SP), tracks kept apart by guard bands instead of the heads' azimuth (no crosstalk, no phase scheme, no comb), the tape's head losses, noise and dropouts, the transport's timing errors, head wear and clogging, and playback through DOC, TBC and noise reduction by deck class, from an industrial deck to a broadcast BVU. The final tape can play on a deck of another band (a Low Band deck plays High Band in black and white). NTSC (525) and PAL (625), up to 10 generations. The sound goes on the two linear audio tracks.

### Track crosstalk (`crosstalk`)

Scales what the head picks up from the neighbouring tracks: nothing on U-matic, whose guard bands keep them apart (off-track heads still read the neighbour: see the tracking error).

**Looks like:** A faint mix of the neighbouring track's picture into this one. The neighbour holds the next lines, so on a still or slow picture it hardly shows; it shows on motion and fine detail, and as colour from the other field where the deck's comb can't cancel it.

**Cause:** The head also reads the neighbouring tracks, which the slower speeds record narrower than the head; the heads' azimuth rejects it well at high frequencies, less at low ones.

*default 1 · typical 0.5–1.5 · 0: none*

| Value | What you see |
|---|---|
| 0.5 | less than the format's |
| 1 | the format's own: invisible on a still picture |
| 2 | still hard to see: faint, on motion |
| 4 | a faint mix of lines on moving detail |

Dropouts, Dropout length, Edge damage, Tape noise, Tracking error, Tracking slant, Jitter, Wow and flutter, Head-switch skew, Head-switch transient, Tape tension error, Head wear, Head clog, Audio ALC, Record level: as on [VHS](#format-vhs).

### Simple mode

Each scale sets a group of the settings above, from 0 (pristine) to 7; `--set NODE.SCALE=LEVEL` on the command line.

**Tape condition** (`tape`): The tape's wear: dropouts, their length, damage at its edges and its noise.

| Level | What you see | Settings |
|---|---|---|
| 0 Pristine | A fresh premium tape: no dropouts, cleaner than usual. | Dropouts 0, Dropout length 5 µs, Edge damage 0 ×, Tape noise 0.5 |
| 1 Fresh | A new tape: a dropout streak every couple of seconds. | Dropouts 0.5, Dropout length 10 µs, Edge damage 0 ×, Tape noise 0.75 |
| 2 Used | A used tape: a few dropouts a second, the format's own grain. | Dropouts 2, Dropout length 15 µs, Edge damage 0 ×, Tape noise 1 |
| 3 Well used | A few streaks a second, some at the top and bottom; a little grainier. | Dropouts 5, Dropout length 20 µs, Edge damage 1 ×, Tape noise 1.5 |
| 4 Worn | A worn tape: a streak every few frames, the edges flickering, grainier. | Dropouts 10, Dropout length 25 µs, Edge damage 2 ×, Tape noise 2 |
| 5 Shedding | A streak in most frames, the edges chewed; visibly grainy. | Dropouts 25, Dropout length 35 µs, Edge damage 4 ×, Tape noise 3 |
| 6 Badly shedding | Two streaks in most frames, some across the picture; blotchy colour. | Dropouts 50, Dropout length 50 µs, Edge damage 8 ×, Tape noise 4 |
| 7 Ruined | Several streaks in every frame, the edges a band of them; heavy grain. | Dropouts 150, Dropout length 80 µs, Edge damage 15 ×, Tape noise 7 |

**Transport** (`transport`): The deck's mechanics: jitter, wow and flutter, head-switch skew, tape tension, tracking and the sound's flutter.

| Level | What you see | Settings |
|---|---|---|
| 0 Studio | A broadcast transport: straight verticals, a steady picture. | Jitter 5 ns, Wow and flutter 0.2 µs, Head-switch skew 0.3 µs, Tape tension error 0 µs, Tracking error 0, Tracking slant 0, Audio flutter 0.05 % |
| 1 Good deck | A good deck: straight verticals, no visible sway. | Jitter 10 ns, Wow and flutter 0.5 µs, Head-switch skew 0.5 µs, Tape tension error 0 µs, Tracking error 0, Tracking slant 0, Audio flutter 0.1 % |
| 2 Ordinary | An ordinary deck: steady verticals, the last line ragged. | Jitter 10 ns, Wow and flutter 0.5 µs, Head-switch skew 1 µs, Tape tension error 0 µs, Tracking error 0, Tracking slant 0, Audio flutter 0.15 % |
| 3 Tired | Verticals shimmer, a slight lean; the tracking a little off, not yet visible. | Jitter 40 ns, Wow and flutter 2 µs, Head-switch skew 2 µs, Tape tension error 1 µs, Tracking error 0.3, Tracking slant 0.1, Audio flutter 0.5 % |
| 4 Worn | Ragged verticals, a slow sway, the top of the picture bending a little. | Jitter 60 ns, Wow and flutter 4 µs, Head-switch skew 3 µs, Tape tension error 2 µs, Tracking error 0.5, Tracking slant 0.2, Audio flutter 0.8 % |
| 5 Poor | Ragged verticals, a sway, a bend at the top and a band of noise at the bottom. | Jitter 80 ns, Wow and flutter 7 µs, Head-switch skew 5 µs, Tape tension error 4 µs, Tracking error 0.7, Tracking slant 0.3, Audio flutter 1.2 % |
| 6 Bad | Ragged verticals with streaks of wrong colour, a clear bend at the top, the bottom torn. | Jitter 100 ns, Wow and flutter 12 µs, Head-switch skew 8 µs, Tape tension error 8 µs, Tracking error 0.75, Tracking slant 0.35, Audio flutter 2 % |
| 7 Ruined | Frayed verticals, the colour in streaks of wrong hue, bent hard at the top, the bottom third torn. | Jitter 200 ns, Wow and flutter 20 µs, Head-switch skew 12 µs, Tape tension error 15 µs, Tracking error 0.8, Tracking slant 0.4, Audio flutter 3 % |

**Heads** (`heads`): The video heads: their wear, clogging and the crosstalk they pick up.

| Level | What you see | Settings |
|---|---|---|
| 0 New | New heads: nothing to see. | Head wear 0, Head clog 0, Track crosstalk 1 |
| 1 Run in | Run-in heads: no visible change. | Head wear 0.1, Head clog 0, Track crosstalk 1 |
| 2 Well used | A well-used deck: hardly visible. | Head wear 0.3, Head clog 0, Track crosstalk 1 |
| 3 Dirty | A snowy burst about once a minute as a head clogs and clears. | Head wear 0.4, Head clog 0.01, Track crosstalk 1.2 |
| 4 Worn | Slightly grainier and softer; a snowy burst about every 10 s. | Head wear 0.6, Head clog 0.05, Track crosstalk 1.5 |
| 5 Clogging | A snowy, colourless burst about every 5 s. | Head wear 0.7, Head clog 0.1, Track crosstalk 2 |
| 6 Badly clogged | Snowy a third of the time, in bursts every couple of seconds. | Head wear 0.85, Head clog 0.3, Track crosstalk 3 |
| 7 Ruined | Grainy and soft, snowy more often than not. | Head wear 1, Head clog 0.6, Track crosstalk 4 |

### Presets

| Preset | What it recreates |
|---|---|
| Low Band, industrial deck (`lb_industrial`) | A Low Band recording played on an industrial deck without a TBC: a school's or a corporate video department's tape, soft with smeared colour. |
| High Band, broadcast deck (`hb_broadcast`) | A PAL High Band (BVU) news recording played on a broadcast deck with a full TBC: sharper, and steady. Needs a 625-line (PAL) input: High Band was a PAL format. |
| SP, broadcast deck (`sp_broadcast`) | An SP recording on a broadcast deck with a full TBC: U-matic at its best, an ENG camera's tape of the late 1980s. |
| Played without a TBC (`no_tbc`) | An old Low Band tape on a tired industrial deck without a TBC: the top of the picture flags sideways, the head switch tears the bottom lines, verticals wobble. |
| Copy to another U-matic deck (`dub`) | A Low Band tape copied once to another U-matic deck over the dub link (Y/688), as edit suites did: the noise builds, but the colour stays under and keeps more of its detail than over composite. |
| High Band tape on a Low Band deck (`hb_on_lb`) | A PAL High Band (BVU) tape played on an industrial Low Band deck: the deck finds no colour-under where it looks, so the picture is black and white, and softer through the Low Band deck's low-pass. Needs a 625-line (PAL) input. |


<a id="format-minidv"></a>

## miniDV (`format.minidv`)

A miniDV deck (IEC 61834, DV25) recording its input and playing it back: FFmpeg's dvvideo encoder (intra-frame DCT with adaptive 2-4-8 field coding, segment-based fixed-rate quantisation) at 720×480 4:1:1 or 720×576 4:2:0 with DV's line-sequential chroma, 4:3 or 16:9. Outputs the decoded picture and the DIF stream (.dv). The tape loses blocks in bursts along its tracks and to clogged heads; the deck corrects short bursts and conceals the rest with the previous frame's macroblocks, scattered by DV's shuffling.

### Tape errors (`errors`)

Error bursts per second: dropouts, scratches and dirt along the tracks. Short bursts are corrected; longer ones lose blocks, which the deck conceals.

**Looks like:** Nothing, until a burst is longer than the deck can correct: then a dozen or more macroblocks, scattered over the picture by DV's shuffling, are concealed with the previous frame's, which shows as small stale squares where things move.

**Cause:** Dropouts, scratches and dirt along the tape's tracks, as on any tape; the narrower the tracks, the touchier: miniDV's are 10 µm, DVCAM's 15, DVCPRO's 18.

*default 1 · typical 0–20*

| Value | What you see |
|---|---|
| 1 | a burst of stale squares every few seconds: a used tape |
| 5 | about one a second |
| 20 | every few frames: a worn tape |
| 100 | in every frame |
| 500 | a mosaic of stale squares, the picture lagging behind itself |

![Tape errors at 500, with Concealment None: errors flagged, shown as grey blocks](impairments/format-minidv-errors.jpg)
*Tape errors at 500, with Concealment None: errors flagged, shown as grey blocks.*

### Burst length (`burst_length`)

The median burst, in sync blocks along a track (they vary about tenfold either way). The deck corrects up to 11 lost sync blocks per track.

**Looks like:** How many errors get through: the deck corrects up to 11 lost sync blocks a track, so short bursts vanish and long ones lose a block of the picture for every sync block.

**Cause:** The size of the flaw on the tape: a speck, a scratch, a crease.

*default 6 · typical 3–30*

| Value | What you see |
|---|---|
| 3 | almost every burst corrected |
| 6 | a quarter of the bursts get through: a used tape |
| 14 | most get through |
| 40 | every one gets through, with a large patch of squares |

![Burst length at 40, with Concealment None: errors flagged, shown as grey blocks, Tape errors 20](impairments/format-minidv-burst_length.jpg)
*Burst length at 40, with Concealment None: errors flagged, shown as grey blocks, Tape errors 20.*

### Head clog (`clog`)

The share of the time a head is clogged: its tracks are lost (every other track, every fourth on DVCPRO50 and HD): bands across the picture stale.

**Looks like:** Bursts of about half a second in which one head reads nothing: its tracks are lost (every other track; every fourth on the four heads of DVCPRO50 and HD), and a track holds a band across the picture: those bands are concealed (stale on motion, or grey); when both heads clog, the picture freezes whole.

**Cause:** Oxide and dirt building up on a head; DV's tiny heads clog easily, from a dirty deck or tape brands with different lubricants. A cleaning tape clears it.

*default 0 · typical 0–0.05*

| Value | What you see |
|---|---|
| 0.01 | a burst about once a minute |
| 0.05 | about every 10 s |
| 0.15 | every few seconds |
| 0.5 | broken up half the time |

![Head clog at 0.5, with Concealment None: errors flagged, shown as grey blocks](impairments/format-minidv-clog.jpg)
*Head clog at 0.5, with Concealment None: errors flagged, shown as grey blocks.*

### Both heads (`clog_both`)

The share of clogs that take both heads: the whole frame is lost.

**Looks like:** Of the clogs, the share that take both heads: the whole picture freezes (or goes blue or black, per Total loss) instead of breaking into a half mosaic.

**Cause:** A heavier build-up, or a deck dirty enough that both heads clog at once.

*default 0.2 · typical 0.1–0.4*

| Value | What you see |
|---|---|
| 0.1 | now and then a clog freezes the picture |
| 0.5 | half the clogs freeze it |
| 1 | every clog freezes it |

### Concealment (`concealment`)

What the deck does with blocks it can't read.

**Looks like:** What lost blocks look like: the previous frame's (invisible on a still picture, stale squares on motion), grey squares, or garbage decoded as it is (squares of coloured noise).

**Cause:** Decks always conceal from the previous frame; capture software and some decks' error displays show the errors instead.

*default previous · options: Previous frame (as decks do); None: errors flagged, shown as grey blocks; None: errors flagged, decoded as they are*

### Total loss (`total_loss`)

What the deck shows when a whole frame is lost.

**Looks like:** What a frame with nothing readable shows: the last picture frozen, blue or black.

**Cause:** Decks freeze the last picture; some camcorders and capture programs show blue or black.

*default freeze · options: Freeze the last picture; Blue screen; Black screen*

### Error correction (`ecc`)

The deck's outer (C2) error correction, which fills short bursts.

**Looks like:** Off, every error burst shows, however short.

**Cause:** The deck's outer Reed-Solomon code (C2), which fills up to 11 lost sync blocks a track; turning it off shows how much it hides.

*default true*

### Simple mode

Each scale sets a group of the settings above, from 0 (pristine) to 7; `--set NODE.SCALE=LEVEL` on the command line.

**Tape condition** (`tape`): The tape's errors: how many, and how long their bursts are.

| Level | What you see | Settings |
|---|---|---|
| 0 Pristine | No errors. | Tape errors 0, Burst length 3 |
| 1 Fresh | A burst of stale squares now and then, most of them corrected. | Tape errors 0.3, Burst length 4 |
| 2 Used | A used tape: a burst of stale squares every few seconds. | Tape errors 1, Burst length 6 |
| 3 Well used | Stale squares about once a second. | Tape errors 5, Burst length 8 |
| 4 Worn | A worn tape: squares every few frames. | Tape errors 20, Burst length 10 |
| 5 Poor | Squares in most frames. | Tape errors 60, Burst length 14 |
| 6 Bad | Squares in every frame, some in large patches. | Tape errors 150, Burst length 25 |
| 7 Ruined | A mosaic of stale squares, the picture lagging behind itself. | Tape errors 500, Burst length 40 |

**Heads** (`heads`): Clogging heads: how often, and how often both heads clog at once.

| Level | What you see | Settings |
|---|---|---|
| 0 Clean | Clean heads: no clogs. | Head clog 0 |
| 1 Dusty | A short clog every few minutes: bands across the picture go stale. | Head clog 0.005, Both heads 0.1 |
| 2 Dirty | A clog about once a minute. | Head clog 0.01, Both heads 0.1 |
| 3 Clogging | A clog every half minute or so. | Head clog 0.03, Both heads 0.15 |
| 4 Clogged | A clog about every 10 s, now and then freezing the picture. | Head clog 0.05, Both heads 0.2 |
| 5 Badly clogged | A clog every few seconds. | Head clog 0.15, Both heads 0.3 |
| 6 Bad | Broken up much of the time, often frozen. | Head clog 0.3, Both heads 0.4 |
| 7 Ruined | Broken up most of the time, frozen half of it. | Head clog 0.6, Both heads 0.6 |

### Presets

| Preset | What it recreates |
|---|---|
| Fresh tape, clean heads (`fresh`) | A new tape on a clean deck: an error now and then, all hidden by the error correction. |
| Used tape (`used`) | A tape that has been recorded and played a few times: the odd concealed block. |
| Worn tape: frequent blocks (`worn`) | A tape recorded over and over: frequent blocks, some of them visibly concealed from the last frame. |
| Clogging head (`clogged_head`) | Oxide building up on a head: now and then the picture breaks into blocks for a moment, sometimes freezing. |
| Dying tape on a dirty deck, errors shown grey (`dying`) | A shedding tape on a dirty deck, with the errors shown as grey blocks and lost frames as blue, as a deck's error display does. |


<a id="format-digital8"></a>

## Digital8 (`format.digital8`)

A Digital8 deck: the DV25 bitstream of miniDV (IEC 61834) recorded on Hi8/Video8 tape, at 720×480 4:1:1 or 720×576 4:2:0, 4:3 or 16:9, with the same tape errors, head clogs, error correction and concealment. Outputs the decoded picture and the DIF stream (.dv).

Tape errors, Burst length, Head clog, Both heads, Concealment, Total loss, Error correction: as on [miniDV](#format-minidv).

### Simple mode

Each scale sets a group of the settings above, from 0 (pristine) to 7; `--set NODE.SCALE=LEVEL` on the command line.

**Tape condition** (`tape`): The tape's errors: how many, and how long their bursts are.

| Level | What you see | Settings |
|---|---|---|
| 0 Pristine | No errors. | Tape errors 0, Burst length 3 |
| 1 Fresh | A burst of stale squares now and then, most of them corrected. | Tape errors 0.3, Burst length 4 |
| 2 Used | A used tape: a burst of stale squares every few seconds. | Tape errors 1, Burst length 6 |
| 3 Well used | Stale squares about once a second. | Tape errors 5, Burst length 8 |
| 4 Worn | A worn tape: squares every few frames. | Tape errors 20, Burst length 10 |
| 5 Poor | Squares in most frames. | Tape errors 60, Burst length 14 |
| 6 Bad | Squares in every frame, some in large patches. | Tape errors 150, Burst length 25 |
| 7 Ruined | A mosaic of stale squares, the picture lagging behind itself. | Tape errors 500, Burst length 40 |

**Heads** (`heads`): Clogging heads: how often, and how often both heads clog at once.

| Level | What you see | Settings |
|---|---|---|
| 0 Clean | Clean heads: no clogs. | Head clog 0 |
| 1 Dusty | A short clog every few minutes: bands across the picture go stale. | Head clog 0.005, Both heads 0.1 |
| 2 Dirty | A clog about once a minute. | Head clog 0.01, Both heads 0.1 |
| 3 Clogging | A clog every half minute or so. | Head clog 0.03, Both heads 0.15 |
| 4 Clogged | A clog about every 10 s, now and then freezing the picture. | Head clog 0.05, Both heads 0.2 |
| 5 Badly clogged | A clog every few seconds. | Head clog 0.15, Both heads 0.3 |
| 6 Bad | Broken up much of the time, often frozen. | Head clog 0.3, Both heads 0.4 |
| 7 Ruined | Broken up most of the time, frozen half of it. | Head clog 0.6, Both heads 0.6 |

### Presets

| Preset | What it recreates |
|---|---|
| Fresh tape, clean heads (`fresh`) | A new tape on a clean deck: an error now and then, all hidden by the error correction. |
| Used tape (`used`) | A tape that has been recorded and played a few times: the odd concealed block. |
| Worn tape: frequent blocks (`worn`) | A tape recorded over and over: frequent blocks, some of them visibly concealed from the last frame. |
| Clogging head (`clogged_head`) | Oxide building up on a head: now and then the picture breaks into blocks for a moment, sometimes freezing. |
| Dying tape on a dirty deck, errors shown grey (`dying`) | A shedding tape on a dirty deck, with the errors shown as grey blocks and lost frames as blue, as a deck's error display does. |
| Recorded on an old Video8 tape (`old_video8`) | Digital8 recorded on a Video8 tape (as the format allowed): its thicker tracks and older oxide give more errors. |


<a id="format-dvcam"></a>

## DVCAM (`format.dvcam`)

A DVCAM deck (Sony's professional DV): the DV25 bitstream of miniDV (IEC 61834) at 720×480 4:1:1 or 720×576 4:2:0, 4:3 or 16:9, on 15 µm tracks instead of miniDV's 10 (the tape runs half as fast again), so a tape fails less: the default tape is cleaner. The same tape errors, head clogs, error correction and concealment. Outputs the decoded picture and the DIF stream (.dv).

Tape errors, Burst length, Head clog, Both heads, Concealment, Total loss, Error correction: as on [miniDV](#format-minidv).

### Simple mode

Each scale sets a group of the settings above, from 0 (pristine) to 7; `--set NODE.SCALE=LEVEL` on the command line.

**Tape condition** (`tape`): The tape's errors: how many, and how long their bursts are.

| Level | What you see | Settings |
|---|---|---|
| 0 Pristine | No errors. | Tape errors 0, Burst length 3 |
| 1 Fresh | A burst of stale squares now and then, most of them corrected. | Tape errors 0.3, Burst length 4 |
| 2 Used | A used tape: a burst of stale squares every few seconds. | Tape errors 1, Burst length 6 |
| 3 Well used | Stale squares about once a second. | Tape errors 5, Burst length 8 |
| 4 Worn | A worn tape: squares every few frames. | Tape errors 20, Burst length 10 |
| 5 Poor | Squares in most frames. | Tape errors 60, Burst length 14 |
| 6 Bad | Squares in every frame, some in large patches. | Tape errors 150, Burst length 25 |
| 7 Ruined | A mosaic of stale squares, the picture lagging behind itself. | Tape errors 500, Burst length 40 |

**Heads** (`heads`): Clogging heads: how often, and how often both heads clog at once.

| Level | What you see | Settings |
|---|---|---|
| 0 Clean | Clean heads: no clogs. | Head clog 0 |
| 1 Dusty | A short clog every few minutes: bands across the picture go stale. | Head clog 0.005, Both heads 0.1 |
| 2 Dirty | A clog about once a minute. | Head clog 0.01, Both heads 0.1 |
| 3 Clogging | A clog every half minute or so. | Head clog 0.03, Both heads 0.15 |
| 4 Clogged | A clog about every 10 s, now and then freezing the picture. | Head clog 0.05, Both heads 0.2 |
| 5 Badly clogged | A clog every few seconds. | Head clog 0.15, Both heads 0.3 |
| 6 Bad | Broken up much of the time, often frozen. | Head clog 0.3, Both heads 0.4 |
| 7 Ruined | Broken up most of the time, frozen half of it. | Head clog 0.6, Both heads 0.6 |

### Presets

| Preset | What it recreates |
|---|---|
| Fresh tape, clean heads (`fresh`) | A new tape on a clean deck: an error now and then, all hidden by the error correction. |
| Used tape (`used`) | A tape that has been recorded and played a few times: the odd concealed block. |
| Worn tape: frequent blocks (`worn`) | A tape recorded over and over: frequent blocks, some of them visibly concealed from the last frame. |
| Clogging head (`clogged_head`) | Oxide building up on a head: now and then the picture breaks into blocks for a moment, sometimes freezing. |
| Dying tape on a dirty deck, errors shown grey (`dying`) | A shedding tape on a dirty deck, with the errors shown as grey blocks and lost frames as blue, as a deck's error display does. |


<a id="format-dvcpro"></a>

## DVCPRO (`format.dvcpro`)

A DVCPRO deck (Panasonic, SMPTE 314M, D-7): DV at 25 Mbit/s, but 4:1:1 on both systems (720×480 and 720×576: on 625 it keeps DV's vertical colour detail and halves the horizontal instead), 4:3 or 16:9, on 18 µm tracks of metal-particle tape, so a tape fails less: the default tape is cleaner. The same tape errors, head clogs, error correction and concealment as miniDV. Outputs the decoded picture and the DIF stream (.dv).

Tape errors, Burst length, Head clog, Both heads, Concealment, Total loss, Error correction: as on [miniDV](#format-minidv).

### Simple mode

Each scale sets a group of the settings above, from 0 (pristine) to 7; `--set NODE.SCALE=LEVEL` on the command line.

**Tape condition** (`tape`): The tape's errors: how many, and how long their bursts are.

| Level | What you see | Settings |
|---|---|---|
| 0 Pristine | No errors. | Tape errors 0, Burst length 3 |
| 1 Fresh | A burst of stale squares now and then, most of them corrected. | Tape errors 0.3, Burst length 4 |
| 2 Used | A used tape: a burst of stale squares every few seconds. | Tape errors 1, Burst length 6 |
| 3 Well used | Stale squares about once a second. | Tape errors 5, Burst length 8 |
| 4 Worn | A worn tape: squares every few frames. | Tape errors 20, Burst length 10 |
| 5 Poor | Squares in most frames. | Tape errors 60, Burst length 14 |
| 6 Bad | Squares in every frame, some in large patches. | Tape errors 150, Burst length 25 |
| 7 Ruined | A mosaic of stale squares, the picture lagging behind itself. | Tape errors 500, Burst length 40 |

**Heads** (`heads`): Clogging heads: how often, and how often both heads clog at once.

| Level | What you see | Settings |
|---|---|---|
| 0 Clean | Clean heads: no clogs. | Head clog 0 |
| 1 Dusty | A short clog every few minutes: bands across the picture go stale. | Head clog 0.005, Both heads 0.1 |
| 2 Dirty | A clog about once a minute. | Head clog 0.01, Both heads 0.1 |
| 3 Clogging | A clog every half minute or so. | Head clog 0.03, Both heads 0.15 |
| 4 Clogged | A clog about every 10 s, now and then freezing the picture. | Head clog 0.05, Both heads 0.2 |
| 5 Badly clogged | A clog every few seconds. | Head clog 0.15, Both heads 0.3 |
| 6 Bad | Broken up much of the time, often frozen. | Head clog 0.3, Both heads 0.4 |
| 7 Ruined | Broken up most of the time, frozen half of it. | Head clog 0.6, Both heads 0.6 |

### Presets

| Preset | What it recreates |
|---|---|
| Fresh tape, clean heads (`fresh`) | A new tape on a clean deck: an error now and then, all hidden by the error correction. |
| Used tape (`used`) | A tape that has been recorded and played a few times: the odd concealed block. |
| Worn tape: frequent blocks (`worn`) | A tape recorded over and over: frequent blocks, some of them visibly concealed from the last frame. |
| Clogging head (`clogged_head`) | Oxide building up on a head: now and then the picture breaks into blocks for a moment, sometimes freezing. |
| Dying tape on a dirty deck, errors shown grey (`dying`) | A shedding tape on a dirty deck, with the errors shown as grey blocks and lost frames as blue, as a deck's error display does. |


<a id="format-dvcpro50"></a>

## DVCPRO50 (`format.dvcpro50`)

A DVCPRO50 deck (Panasonic, SMPTE 314M): DV at 50 Mbit/s, 4:2:2 at 720×480 or 720×576, 4:3 or 16:9: two DV channels a frame, so twice DVCPRO's bits, half its compression and full studio colour. The tape runs twice as fast past four heads, so a clogged head loses every fourth track; otherwise the same tape errors, error correction and concealment as DVCPRO. Outputs the decoded picture and the DIF stream (.dv).

Tape errors, Burst length, Head clog, Both heads, Concealment, Total loss, Error correction: as on [miniDV](#format-minidv).

### Simple mode

Each scale sets a group of the settings above, from 0 (pristine) to 7; `--set NODE.SCALE=LEVEL` on the command line.

**Tape condition** (`tape`): The tape's errors: how many, and how long their bursts are.

| Level | What you see | Settings |
|---|---|---|
| 0 Pristine | No errors. | Tape errors 0, Burst length 3 |
| 1 Fresh | A burst of stale squares now and then, most of them corrected. | Tape errors 0.3, Burst length 4 |
| 2 Used | A used tape: a burst of stale squares every few seconds. | Tape errors 1, Burst length 6 |
| 3 Well used | Stale squares about once a second. | Tape errors 5, Burst length 8 |
| 4 Worn | A worn tape: squares every few frames. | Tape errors 20, Burst length 10 |
| 5 Poor | Squares in most frames. | Tape errors 60, Burst length 14 |
| 6 Bad | Squares in every frame, some in large patches. | Tape errors 150, Burst length 25 |
| 7 Ruined | A mosaic of stale squares, the picture lagging behind itself. | Tape errors 500, Burst length 40 |

**Heads** (`heads`): Clogging heads: how often, and how often both heads clog at once.

| Level | What you see | Settings |
|---|---|---|
| 0 Clean | Clean heads: no clogs. | Head clog 0 |
| 1 Dusty | A short clog every few minutes: bands across the picture go stale. | Head clog 0.005, Both heads 0.1 |
| 2 Dirty | A clog about once a minute. | Head clog 0.01, Both heads 0.1 |
| 3 Clogging | A clog every half minute or so. | Head clog 0.03, Both heads 0.15 |
| 4 Clogged | A clog about every 10 s, now and then freezing the picture. | Head clog 0.05, Both heads 0.2 |
| 5 Badly clogged | A clog every few seconds. | Head clog 0.15, Both heads 0.3 |
| 6 Bad | Broken up much of the time, often frozen. | Head clog 0.3, Both heads 0.4 |
| 7 Ruined | Broken up most of the time, frozen half of it. | Head clog 0.6, Both heads 0.6 |

### Presets

| Preset | What it recreates |
|---|---|
| Fresh tape, clean heads (`fresh`) | A new tape on a clean deck: an error now and then, all hidden by the error correction. |
| Used tape (`used`) | A tape that has been recorded and played a few times: the odd concealed block. |
| Worn tape: frequent blocks (`worn`) | A tape recorded over and over: frequent blocks, some of them visibly concealed from the last frame. |
| Clogging head (`clogged_head`) | Oxide building up on a head: now and then the picture breaks into blocks for a moment, sometimes freezing. |
| Dying tape on a dirty deck, errors shown grey (`dying`) | A shedding tape on a dirty deck, with the errors shown as grey blocks and lost frames as blue, as a deck's error display does. |


<a id="format-dvcpro_hd"></a>

## DVCPRO HD (`format.dvcpro_hd`)

A DVCPRO HD deck (Panasonic, SMPTE 370M, D-12): DV at 100 Mbit/s, 4:2:2 BT.709, the HD picture subsampled horizontally before coding: 1080i as 1280×1080 (59.94 Hz) or 1440×1080 (50 Hz), top field first, and 720p as 960×720 (59.94 or 50 frames/s), shown at 16:9. A third of 1080i59.94's and 720p's horizontal detail is gone, a quarter of 1080i50's: much of its look. Four DV channels a frame on 1080i, two on 720p; four heads, so a clogged head loses every fourth track; otherwise the same tape errors, error correction and concealment as DVCPRO. Outputs the decoded picture (at the recorded width, its pixel aspect stretching it to 16:9) and the DIF stream (.dv).

Tape errors, Burst length, Head clog, Both heads, Concealment, Total loss, Error correction: as on [miniDV](#format-minidv).

### Simple mode

Each scale sets a group of the settings above, from 0 (pristine) to 7; `--set NODE.SCALE=LEVEL` on the command line.

**Tape condition** (`tape`): The tape's errors: how many, and how long their bursts are.

| Level | What you see | Settings |
|---|---|---|
| 0 Pristine | No errors. | Tape errors 0, Burst length 3 |
| 1 Fresh | A burst of stale squares now and then, most of them corrected. | Tape errors 0.3, Burst length 4 |
| 2 Used | A used tape: a burst of stale squares every few seconds. | Tape errors 1, Burst length 6 |
| 3 Well used | Stale squares about once a second. | Tape errors 5, Burst length 8 |
| 4 Worn | A worn tape: squares every few frames. | Tape errors 20, Burst length 10 |
| 5 Poor | Squares in most frames. | Tape errors 60, Burst length 14 |
| 6 Bad | Squares in every frame, some in large patches. | Tape errors 150, Burst length 25 |
| 7 Ruined | A mosaic of stale squares, the picture lagging behind itself. | Tape errors 500, Burst length 40 |

**Heads** (`heads`): Clogging heads: how often, and how often both heads clog at once.

| Level | What you see | Settings |
|---|---|---|
| 0 Clean | Clean heads: no clogs. | Head clog 0 |
| 1 Dusty | A short clog every few minutes: bands across the picture go stale. | Head clog 0.005, Both heads 0.1 |
| 2 Dirty | A clog about once a minute. | Head clog 0.01, Both heads 0.1 |
| 3 Clogging | A clog every half minute or so. | Head clog 0.03, Both heads 0.15 |
| 4 Clogged | A clog about every 10 s, now and then freezing the picture. | Head clog 0.05, Both heads 0.2 |
| 5 Badly clogged | A clog every few seconds. | Head clog 0.15, Both heads 0.3 |
| 6 Bad | Broken up much of the time, often frozen. | Head clog 0.3, Both heads 0.4 |
| 7 Ruined | Broken up most of the time, frozen half of it. | Head clog 0.6, Both heads 0.6 |

### Presets

| Preset | What it recreates |
|---|---|
| Fresh tape, clean heads (`fresh`) | A new tape on a clean deck: an error now and then, all hidden by the error correction. |
| Used tape (`used`) | A tape that has been recorded and played a few times: the odd concealed block. |
| Worn tape: frequent blocks (`worn`) | A tape recorded over and over: frequent blocks, some of them visibly concealed from the last frame. |
| Clogging head (`clogged_head`) | Oxide building up on a head: now and then the picture breaks into blocks for a moment, sometimes freezing. |
| Dying tape on a dirty deck, errors shown grey (`dying`) | A shedding tape on a dirty deck, with the errors shown as grey blocks and lost frames as blue, as a deck's error display does. |


<a id="format-dvd"></a>

## DVD-Video (`format.dvd`)

A DVD-Video disc and its player: FFmpeg's mpeg2video encoder under the DVD-Video Book's rules (MPEG-2 MP@ML 4:2:0 at 720, 704 or 352 × 480/576 or SIF, up to 9.8 Mbit/s through a 1.8 Mbit VBV buffer, GOPs of up to 18 or 15 pictures), 4:3 or 16:9, VBR or CBR, one or two passes, with film flagged for the player's 2:3 pulldown. Presets from a Hollywood disc to a recorder's 8-hour mode. The disc: scratches across or along the track, disc rot, the drive's error correction, and a player that decodes through damage or freezes. Outputs the player's picture and the MPEG-2 video stream (.vob or .m2v).

### Scratches (`scratches`)

Scratches on the read side deep enough to disturb the laser, over the whole disc. The drive's error correction hides each one where it crosses the track at a steep angle; one along the track loses whole blocks of sectors every turn.

**Looks like:** Nothing while the drive's error correction keeps up; past it, a moment of blocks: part of a picture lost, then smeared or stuck (or the picture freezing) until the next I-picture, about half a second later.

**Cause:** Handling: fingers, cases, tables and wiping. Scratches across the track (radial) cost a fraction of a millimetre per turn, which the correction fills; ones along it (from wiping round the disc) lose whole blocks.

*default 3 · typical 0–50*

| Value | What you see |
|---|---|
| 3 | a handled disc: nothing visible |
| 15 | across the track, still nothing; along it, the odd breakup |
| 50 | breakups now and then, more along the track |
| 150 | a disc that skips and breaks up often |

![Scratches at 150](impairments/format-dvd-scratches.jpg)
*Scratches at 150.*

### Scratch direction (`direction`)

Which way the scratches run across the track.

**Looks like:** Across the track (radial), scratches are rarely seen; along it, the same scratches break the picture up often.

**Cause:** How the disc was wiped or handled: from the centre out (as the makers advise), any way, or round and round.

*default radial · options: Radial (wiped from the centre out); Any way (handling marks); Along the track (wiped round the disc)*

### Scratch width (`scratch_width`)

The median scratch's width.

**Looks like:** Wider scratches lose more track each turn: hairlines are corrected, gouges break the picture up.

**Cause:** What made them: a fingernail, grit under the disc, a key.

*default 0.2 mm · typical 0.05–0.5 mm*

| Value | What you see |
|---|---|
| 0.05 mm | hairlines: always corrected |
| 0.2 mm | ordinary scratches |
| 1 mm | deep scratches |
| 2.5 mm | gouges |

### Disc rot (`rot`)

Spots where the reflective layer has gone, more towards the rim.

**Looks like:** Breakups that grow towards the end of the disc (its rim), where the reflective layer has gone in spots; a rotten disc stops playing partway.

**Cause:** The disc's bond or lacquer failing with age, heat or a bad pressing: the aluminium corrodes from the edge in.

*default 0 · typical 0–0.3*

| Value | What you see |
|---|---|
| 0.1 | an early sign: the odd breakup near the rim |
| 0.3 | breakups towards the end |
| 0.6 | frequent breakups, worst at the end |
| 1 | much of the outer disc unreadable |

### Error correction (`ecc`)

The drive's RS-PC error correction, which fills up to 6.35 mm of erased track in each 16-sector block. Off, any erased sector is lost.

**Looks like:** Off, every scratch and spot shows as a breakup.

**Cause:** The drive's RS-PC product code, which fills up to 6.35 mm of lost track in each 32 kB block; turning it off shows how much it hides.

*default true*

### Position on disc (`position`)

Where the title starts, as a share of the disc from the centre: rot is worse towards the rim.

**Looks like:** Where on the disc the title plays from: rot is worse towards the rim.

**Cause:** A disc is read from the centre out, so the end of a long film, or a later episode, lies near the rim.

*default 0 %*

| Value | What you see |
|---|---|
| 0 % | the start of the disc: the least rot |
| 50 % | halfway out |
| 90 % | near the rim: the most rot |

### On read errors (`on_error`)

What the player does with pictures it couldn't read whole.

**Looks like:** What a damaged picture looks like: decoded through the damage (wrong or stuck blocks smearing with motion until the next I-picture), or the last good picture frozen.

**Cause:** Players differ: most decode through, some hold the last good picture.

*default skip · options: Skip: decode what was read; blocks smear until the next I-picture; Freeze: hold the last good picture until a clean I-picture*

### Simple mode

Each scale sets a group of the settings above, from 0 (pristine) to 7; `--set NODE.SCALE=LEVEL` on the command line.

**Disc condition** (`disc`): The disc's wear: its scratches, how wide they are, and rot.

| Level | What you see | Settings |
|---|---|---|
| 0 Mint | No scratches. | Scratches 0, Scratch width 0.2 mm, Disc rot 0 |
| 1 Handled | A handled disc: nothing visible. | Scratches 3, Scratch width 0.2 mm, Disc rot 0 |
| 2 Used | Light scratches, all corrected: still nothing visible. | Scratches 10, Scratch width 0.2 mm, Disc rot 0 |
| 3 Scratched | The odd breakup. | Scratches 25, Scratch width 0.3 mm, Disc rot 0.05 |
| 4 Rental | A rental disc: breakups now and then, the odd one near the rim. | Scratches 50, Scratch width 0.4 mm, Disc rot 0.1 |
| 5 Worn | Frequent breakups, more towards the end. | Scratches 80, Scratch width 0.5 mm, Disc rot 0.2 |
| 6 Damaged | A disc that skips and breaks up often. | Scratches 120, Scratch width 0.7 mm, Disc rot 0.4 |
| 7 Ruined | Breaking up all the time, much of the outer disc unreadable. | Scratches 180, Scratch width 1 mm, Disc rot 0.7 |

**Compression** (`compression`): The video bit rate, from a recorder's best mode down to a starved disc. Levels 0, 1, 3 and 6 are the XP recorder's, a film disc's, the SP and the LP recorder's rates.

| Level | What you see | Settings |
|---|---|---|
| 0 XP | Close to the source: grain and fine detail kept. | Bit rate 9 Mbit/s |
| 1 Film disc | Practically clean: grain kept, the odd soft dark scene. | Bit rate 7 Mbit/s |
| 2 Standard | Clean on calm scenes; grain a little thinned. | Bit rate 6 Mbit/s |
| 3 SP | Grain thinned; fast action blocks a little. | Bit rate 5 Mbit/s |
| 4 Long play | Grain smoothed away, fine detail softer. | Bit rate 4 Mbit/s |
| 5 Starved | Grain gone, flat areas smooth; moving edges ragged. | Bit rate 3 Mbit/s |
| 6 LP | Blocks around moving edges, detail smeared in motion. | Bit rate 2.5 Mbit/s |
| 7 Ruined | Blocky in motion, edges smeared and ringing; still scenes soft. | Bit rate 1.5 Mbit/s |

### Presets

| Preset | What it recreates |
|---|---|
| Hollywood DVD (7 Mbit/s two-pass VBR) (`hollywood`) | A commercial film disc, carefully encoded in two passes: clean, with the odd soft dark scene. |
| Recorder, XP (1 hour: 9 Mbit/s) (`xp_recorder`) | A home DVD recorder's best mode: close to the source, encoded in real time. |
| Recorder, SP (2 hours: 5 Mbit/s) (`sp_recorder`) | A home DVD recorder's standard mode: fine on calm scenes, blocks on fast action and noise. |
| Recorder, LP (4 hours: 2.5 Mbit/s, half D1) (`lp_recorder`) | A recorder's long-play mode: half the horizontal resolution, soft and blocky in motion. |
| Recorder, EP (6 hours: 1.6 Mbit/s, half D1) (`ep_recorder`) | A recorder's extended mode: soft, blocky and smeared on anything that moves. |
| Recorder, SLP (8 hours: 1 Mbit/s, SIF) (`slp_recorder`) | A recorder's longest mode: VHS-like resolution, one field only, heavy blocking. |
| Budget disc (3 Mbit/s CBR) (`budget`) | A cheap pressed disc squeezed at a constant 3 Mbit/s: blocking and mosquito noise in busy scenes. |
| Pristine disc (`pristine`) | A new disc without a mark: it plays perfectly. |
| Played disc (a few fine scratches, all corrected) (`played`) | A disc that has been handled: a few fine scratches the drive corrects completely. |
| Rental disc (scratches every way) (`rental`) | A rental disc handled by many: scratches in every direction, some of them breaking the picture into blocks or freezing it. |
| Badly scratched (wiped round and round) (`scratched`) | A disc wiped in circles: scratches along the track, which the error correction can't spread out, so whole stretches break up. |
| Disc rot (`rotting`) | An old disc whose reflective layer is corroding: errors grow towards the edge (the end of the film). |


<a id="format-vcd"></a>

## Video CD (`format.vcd`)

A Video CD and its player: FFmpeg's mpeg1video encoder under the White Book's rules (MPEG-1 at 352 × 288 or 352 × 240, progressive, a constant 1.15 Mbit/s through a 40 KiB VBV buffer, GOPs of 15 or 18 pictures), 4:3, with film at 23.976 frames/s. The disc: a CD's 2324-byte Mode 2 Form 2 sectors, with only CIRC to correct scratches across or along the track and disc rot, so it breaks up sooner than a DVD; a player that decodes through damage or freezes. Outputs the player's picture and the MPEG-1 system stream (.mpg in the Video CD's sectors).

### Scratches (`scratches`)

Scratches on the read side deep enough to disturb the laser, over the whole disc. A CD's laser spot is wider at the surface than a DVD's (0.8 mm), and CIRC, all the correction a (Super) Video CD's sectors have, fills only 2.4 mm of erased track in each 17.6 mm: scratches a DVD shrugs off break the disc up once enough of them cross the track close together.

**Looks like:** Nothing while CIRC keeps up; past it, a moment of blocks: part of a picture lost, then smeared or stuck (or the picture freezing) until the next I-picture, about half a second later. Scratches that beat it do so at every turn they cross together, so the breakups then come for minutes at a time; a title whose first I-picture is lost starts blank.

**Cause:** Handling: fingers, cases, tables and wiping. Each crossing of the track costs a scratch's width and half the laser spot; CIRC fills 2.4 mm of that in each 17.6 mm of track, so a few scratches crossing close together beat it.

*default 3 · typical 0–30*

| Value | What you see |
|---|---|
| 3 | a handled disc: nothing visible |
| 15 | across the track, still nothing |
| 30 | some discs break up for minutes at a time, others still play |
| 60 | breaking up nearly all the time |

![Scratches at 60, with Scratch direction Any way (handling marks)](impairments/format-vcd-scratches.jpg)
*Scratches at 60, with Scratch direction Any way (handling marks).*

### Scratch direction (`direction`)

Which way the scratches run across the track.

**Looks like:** Across the track (radial), a few scratches are never seen; along it, two or three break the picture up.

**Cause:** How the disc was wiped or handled: from the centre out (as the makers advise), any way, or round and round.

*default radial · options: Radial (wiped from the centre out); Any way (handling marks); Along the track (wiped round the disc)*

### Scratch width (`scratch_width`)

The median scratch's width.

**Looks like:** Wider scratches lose more track each turn: hairlines are corrected, a deep scratch or a gouge breaks the picture up for long stretches.

**Cause:** What made them: a fingernail, grit under the disc, a key.

*default 0.2 mm · typical 0.05–0.5 mm*

| Value | What you see |
|---|---|
| 0.05 mm | hairlines: always corrected |
| 0.5 mm | still corrected |
| 1 mm | deep scratches: now and then long stretches break up |
| 2.5 mm | gouges: long stretches break up on many discs |

### Disc rot (`rot`)

Spots where the reflective layer has gone, more towards the rim.

**Looks like:** Breakups that grow towards the end of the disc (its rim), where the reflective layer has gone in spots. A CD shows them sooner than a DVD: CIRC can't fill a 3 mm spot.

**Cause:** The disc's lacquer failing with age, heat or a bad pressing (or a CD-R's dye fading): the aluminium corrodes from the edge in.

*default 0 · typical 0–0.3*

| Value | What you see |
|---|---|
| 0.02 | an early sign: the odd breakup, more near the rim |
| 0.1 | near the rim, breakups a few times a minute |
| 0.3 | near the rim, a breakup every few seconds |
| 1 | near the rim, broken up a third of the time |

### Error correction (`ecc`)

The drive's CIRC error correction, which fills up to 2.4 mm of erased track within each 17.6 mm it interleaves (Mode 2 Form 2 sectors have no second layer). Off, any erased sector is lost.

**Looks like:** Off, every scratch and spot shows as a breakup.

**Cause:** The drive's CIRC, which fills up to 2.4 mm of lost track in each 17.6 mm it interleaves; turning it off shows how much it hides.

*default true*

### Position on disc (`position`)

Where the track starts, as a share of the disc from the centre: rot is worse towards the rim.

**Looks like:** Where on the disc the track plays from: rot is worse towards the rim.

**Cause:** A disc is read from the centre out, so the end of a film (or the second disc's worth of it on the first) lies near the rim.

*default 0 %*

| Value | What you see |
|---|---|
| 0 % | the start of the disc: the least rot |
| 50 % | halfway out |
| 90 % | near the rim: the most rot |

On read errors: as on [DVD-Video](#format-dvd).

### Simple mode

Each scale sets a group of the settings above, from 0 (pristine) to 7; `--set NODE.SCALE=LEVEL` on the command line.

**Disc condition** (`disc`): The disc's wear: its scratches, how wide they are, and rot.

| Level | What you see | Settings |
|---|---|---|
| 0 Mint | No scratches. | Scratches 0, Scratch width 0.2 mm, Disc rot 0 |
| 1 Handled | A handled disc: nothing visible. | Scratches 3, Scratch width 0.2 mm, Disc rot 0 |
| 2 Used | Light scratches, all corrected: still nothing visible. | Scratches 8, Scratch width 0.2 mm, Disc rot 0 |
| 3 Scratched | The odd breakup, on some discs. | Scratches 12, Scratch width 0.3 mm, Disc rot 0.05 |
| 4 Rental | A rental disc: breakups now and then. | Scratches 15, Scratch width 0.3 mm, Disc rot 0.05 |
| 5 Worn | Frequent breakups, more towards the end. | Scratches 20, Scratch width 0.3 mm, Disc rot 0.1 |
| 6 Damaged | A disc that breaks up much of the time. | Scratches 25, Scratch width 0.35 mm, Disc rot 0.1 |
| 7 Ruined | Breaking up nearly all the time. | Scratches 40, Scratch width 0.5 mm, Disc rot 0.2 |

### Presets

| Preset | What it recreates |
|---|---|
| Pressed Video CD (authoring encoder) (`pressed`) | A commercial disc, carefully encoded with two B-pictures between references: soft (SIF) but clean on calm scenes. |
| Burned CD-R (real-time encoder) (`burned`) | A home-made disc from a capture card or a quick conversion: no B-pictures and plain encoder decisions, so it blocks sooner in motion. |
| Pristine disc (`pristine`) | A new disc without a mark: it plays perfectly. |
| Played disc (a few fine scratches, all corrected) (`played`) | A disc that has been handled: a few fine scratches CIRC corrects completely. |
| Rental disc (scratches every way) (`rental`) | A rental disc handled by many: scratches in every direction; on many discs, stretches that break up into blocks or freeze. |
| Badly scratched (wiped round and round) (`scratched`) | A disc wiped in circles: scratches along the track, which CIRC can't spread out, so whole stretches break up. |
| Disc rot (`rotting`) | An old disc whose reflective layer is corroding: breakups throughout, growing towards the edge (the end of the disc). |


<a id="format-svcd"></a>

## Super Video CD (`format.svcd`)

A Super Video CD and its player: FFmpeg's mpeg2video encoder under IEC 62107's rules (MPEG-2 MP@ML at 480 × 576 or 480 × 480, interlaced or progressive, up to 2.6 Mbit/s through a 1.8 Mbit VBV buffer, GOPs of 15 or 18 pictures), 4:3 or 16:9, with film flagged for the player's 2:3 pulldown. The disc: a CD's 2324-byte Mode 2 Form 2 sectors, with only CIRC to correct scratches and disc rot, so it breaks up sooner than a DVD; a player that decodes through damage or freezes. Outputs the player's picture and the MPEG-2 program stream (.mpg in the disc's sectors).

Scratches, Scratch direction, Scratch width, Disc rot, Error correction, Position on disc: as on [Video CD](#format-vcd).

On read errors: as on [DVD-Video](#format-dvd).

### Simple mode

Each scale sets a group of the settings above, from 0 (pristine) to 7; `--set NODE.SCALE=LEVEL` on the command line.

**Disc condition** (`disc`): The disc's wear: its scratches, how wide they are, and rot.

| Level | What you see | Settings |
|---|---|---|
| 0 Mint | No scratches. | Scratches 0, Scratch width 0.2 mm, Disc rot 0 |
| 1 Handled | A handled disc: nothing visible. | Scratches 3, Scratch width 0.2 mm, Disc rot 0 |
| 2 Used | Light scratches, all corrected: still nothing visible. | Scratches 8, Scratch width 0.2 mm, Disc rot 0 |
| 3 Scratched | The odd breakup, on some discs. | Scratches 12, Scratch width 0.3 mm, Disc rot 0.05 |
| 4 Rental | A rental disc: breakups now and then. | Scratches 15, Scratch width 0.3 mm, Disc rot 0.05 |
| 5 Worn | Frequent breakups, more towards the end. | Scratches 20, Scratch width 0.3 mm, Disc rot 0.1 |
| 6 Damaged | A disc that breaks up much of the time. | Scratches 25, Scratch width 0.35 mm, Disc rot 0.1 |
| 7 Ruined | Breaking up nearly all the time. | Scratches 40, Scratch width 0.5 mm, Disc rot 0.2 |

**Compression** (`compression`): The video bit rate, from the disc's ceiling down to a long film squeezed onto two discs. Level 2 is FFmpeg's Super Video CD target.

| Level | What you see | Settings |
|---|---|---|
| 0 Ceiling | Grain thinned; calm scenes clean. | Bit rate 2.6 Mbit/s |
| 1 Pressed | Grain mostly smoothed away; fast action blocks a little. | Bit rate 2.3 Mbit/s |
| 2 Standard | Grain gone; fast action blocks. | Bit rate 2.04 Mbit/s |
| 3 Long | Flat areas smooth, detail soft; motion blocks. | Bit rate 1.8 Mbit/s |
| 4 Two discs | Blocks around moving edges, detail smeared. | Bit rate 1.5 Mbit/s |
| 5 Squeezed | Blocky in motion, edges ringing. | Bit rate 1.2 Mbit/s |
| 6 Starved | Blocky even in slow motion; still scenes soft. | Bit rate 0.9 Mbit/s |
| 7 Ruined | Blocks everywhere, detail smeared away. | Bit rate 0.6 Mbit/s |

### Presets

| Preset | What it recreates |
|---|---|
| Pressed Super Video CD (authoring encoder) (`pressed`) | A commercial disc, carefully encoded near the ceiling with two B-pictures between references. |
| Burned CD-R (real-time encoder) (`burned`) | A home-made disc from a capture card: FFmpeg's target rate, plain encoder decisions, so it blocks sooner in motion. |
| A film on two discs (`two_discs`) | A two-hour film squeezed onto two 80-minute CD-Rs: about 1.5 Mbit/s, two passes. Blocks around moving edges, detail smeared. |
| Pristine disc (`pristine`) | A new disc without a mark: it plays perfectly. |
| Played disc (a few fine scratches, all corrected) (`played`) | A disc that has been handled: a few fine scratches CIRC corrects completely. |
| Rental disc (scratches every way) (`rental`) | A rental disc handled by many: scratches in every direction; on many discs, stretches that break up into blocks or freeze. |
| Badly scratched (wiped round and round) (`scratched`) | A disc wiped in circles: scratches along the track, which CIRC can't spread out, so whole stretches break up. |
| Disc rot (`rotting`) | An old disc whose reflective layer is corroding: breakups throughout, growing towards the edge (the end of the disc). |


<a id="format-hdv"></a>

## HDV (`format.hdv`)

An HDV camcorder or deck: FFmpeg's mpeg2video encoder under HDV's rules (MPEG-2 MP@H-14, 4:2:0, constant bit rate): HDV 1080 at 1440 × 1080 (16:9), 50i / 60i or 25p / 30p and film flagged for 2:3 pulldown, 25 Mbit/s, GOPs of 15 pictures; or HDV 720 at 1280 × 720, 24p to 60p, 18.3 Mbit/s, GOPs of 6. Recorded as an MPEG transport stream on DV tape, with DV's tape errors and head clogs: what the error correction can't fill breaks the picture up until the next I-picture. Outputs the deck's picture and the transport stream as played back (.m2t).

### On tape errors (`on_error`)

What the deck does with pictures it couldn't read whole.

**Looks like:** What a damaged picture looks like: decoded through the damage (wrong or stuck blocks smearing with motion until the next I-picture, half a second on HDV 1080), or the last good picture frozen.

**Cause:** Decks differ: most decode through, some hold the last good picture.

*default skip · options: Skip: decode what was read; blocks smear until the next I-picture; Freeze: hold the last good picture until a clean I-picture*

### Tape errors (`errors`)

Error bursts per second: dropouts, scratches and dirt along the tracks, as on DV tape. HDV's error correction spreads a burst over 16 tracks and fills it unless it is long; what gets past it breaks the picture up until the next I-picture.

**Looks like:** Nothing, until a burst is longer than the error correction can fill: then the picture breaks into blocks, which smear with the motion until the next I-picture, up to half a second later (a fifth on HDV 720).

**Cause:** Dropouts, scratches and dirt along the tape's 10 µm tracks, as on miniDV; HDV hides more of them, but each one it can't hide costs a whole GOP.

*default 0.3 · typical 0–20*

| Value | What you see |
|---|---|
| 1 | a break-up every few minutes |
| 5 | every half minute or so |
| 20 | every few seconds |
| 100 | broken up nearly all the time |

![Tape errors at 100](impairments/format-hdv-errors.jpg)
*Tape errors at 100.*

### Burst length (`burst_length`)

The median burst, in sync blocks along the tracks (149 a track; they vary about tenfold either way, and a long one runs on into the next tracks). The deck corrects up to 176 lost sync blocks in 16 tracks.

**Looks like:** How many errors get through: the deck fills up to 176 lost sync blocks in 16 tracks, so all but the longest bursts vanish; past that, the picture breaks up until the next I-picture.

**Cause:** The size of the flaw on the tape: a speck, a scratch, a crease.

*default 20 · typical 6–150*

| Value | What you see |
|---|---|
| 6 | every burst corrected |
| 20 | one in a hundred gets through: a break-up every few minutes |
| 50 | one in twelve: every half minute or so |
| 150 | nearly half: every several seconds |

![Burst length at 150, with Tape errors 20](impairments/format-hdv-burst_length.jpg)
*Burst length at 150, with Tape errors 20.*

### Head clog (`clog`)

The share of the time a head is clogged: every other track is lost, more than the error correction can fill, and the picture breaks up.

**Looks like:** Bursts of about half a second in which one head reads nothing: every other track is lost, far more than the error correction fills, and the picture breaks up whole until the clog clears and the next I-picture comes.

**Cause:** Oxide and dirt building up on a head, as on any DV deck. A cleaning tape clears it.

*default 0 · typical 0–0.05*

| Value | What you see |
|---|---|
| 0.01 | a break-up about once a minute |
| 0.05 | about every 10 s |
| 0.15 | every few seconds |
| 0.5 | broken up half the time |

### Simple mode

Each scale sets a group of the settings above, from 0 (pristine) to 7; `--set NODE.SCALE=LEVEL` on the command line.

**Tape condition** (`tape`): The tape's errors: how many, and how long their bursts are.

| Level | What you see | Settings |
|---|---|---|
| 0 Pristine | No errors. | Tape errors 0, Burst length 20 |
| 1 Fresh | An error now and then, nearly all corrected: a break-up every few minutes. | Tape errors 0.3, Burst length 20 |
| 2 Used | A break-up every half minute or so. | Tape errors 1, Burst length 30 |
| 3 Well used | A break-up about every ten seconds. | Tape errors 2, Burst length 40 |
| 4 Worn | A worn tape: a break-up every few seconds. | Tape errors 3, Burst length 50 |
| 5 Poor | About one a second: broken up half the time. | Tape errors 6, Burst length 80 |
| 6 Bad | Broken up nearly all the time. | Tape errors 20, Burst length 150 |
| 7 Ruined | Nothing but break-up and frozen pictures. | Tape errors 100, Burst length 300 |

**Heads** (`heads`): Clogging heads: how often, and how often both heads clog at once.

| Level | What you see | Settings |
|---|---|---|
| 0 Clean | Clean heads: no clogs. | Head clog 0 |
| 1 Dusty | A short break-up every few minutes. | Head clog 0.005, Both heads 0.1 |
| 2 Dirty | A break-up about once a minute. | Head clog 0.01, Both heads 0.1 |
| 3 Clogging | A break-up every half minute or so. | Head clog 0.03, Both heads 0.15 |
| 4 Clogged | A break-up about every 10 s, now and then freezing the picture. | Head clog 0.05, Both heads 0.2 |
| 5 Badly clogged | A break-up every few seconds. | Head clog 0.15, Both heads 0.3 |
| 6 Bad | Broken up much of the time, often frozen. | Head clog 0.3, Both heads 0.4 |
| 7 Ruined | Broken up most of the time, frozen half of it. | Head clog 0.6, Both heads 0.6 |

### Presets

| Preset | What it recreates |
|---|---|
| Fresh tape, clean heads (`fresh`) | A new tape on a clean deck: an error now and then, nearly all corrected. |
| Used tape (`used`) | A tape that has been recorded and played a few times: a break-up every half minute or so. |
| Worn tape: frequent break-ups (`worn`) | A tape recorded over and over: the picture breaks into blocks every few seconds, for up to half a second each time. |
| Clogging head (`clogged_head`) | Oxide building up on a head: now and then the picture breaks up for a moment, sometimes freezing. |
| Dying tape on a dirty deck, the deck holding the picture (`dying`) | A shedding tape on a dirty deck that freezes on the last good picture rather than show the break-up. |


<a id="signal-rf"></a>

## RF (`signal.rf`)

RF: modulates a composite or S-Video signal onto a vision carrier, as a transmitter or a VCR's or console's RF modulator did (vestigial sideband, negative or positive modulation, the sound carrier; a cheap modulator's chroma delay, over-modulation and buzz), at a signal strength in dBµV. On the way: ghosts, another station on the same or a neighbouring channel (a second input), impulse noise and a level change. An RF input gets those only. Audio wired in goes on the sound carrier. A2A and the ADC receive it (and its sound).

### Signal strength (`strength_dbuv`)

The peak envelope at the receiver's input (75 Ω): 70 dBµV is a clean picture, about 50 snow you notice, 30 a picture deep in snow.

**Looks like:** The weaker the signal, the more snow: moving grain over the whole picture, then the colour fading out (the colour killer turns it off) and the picture sinking into the snow.

**Cause:** Distance from the transmitter, hills and buildings in the way, a poor or indoor aerial, long or lossy downleads.

*default 70 dBµV · typical 30–80 dBµV*

| Value | What you see |
|---|---|
| 30 dBµV | deep in snow, no colour: a fringe area on rabbit ears |
| 40 dBµV | heavy snow, the colour still on |
| 50 dBµV | snow you notice |
| 60 dBµV | light grain |
| 70 dBµV | clean but for faint grain: a good roof aerial |

![Signal strength at 30 dBµV](impairments/signal-rf-strength_dbuv.jpg)
*Signal strength at 30 dBµV.*

### Video gain (`video_gain_db`)

The video level into the modulator. Above 0 the whites over-modulate (negative modulation runs out of carrier: crushed whites) and the sync tips pass 100%.

**Looks like:** Too low, a flat, grey, dim picture; too high, whites crushed flat (the carrier runs out) with buzz on the sound, and the sync clipped.

**Cause:** A modulator's video level set wrong, or a source too hot for it.

*default 0 dB · typical -2–2 dB*

| Value | What you see |
|---|---|
| -4 dB | a dim, flat picture |
| 0 dB | right |
| 2 dB | light colours washing out: a console's RF box |
| 5 dB | light colours flattened to white |

![Video gain at 5 dB](impairments/signal-rf-video_gain_db.jpg)
*Video gain at 5 dB.*

### Chroma delay (`chroma_delay_ns`)

How much later the modulator's video stage lets the chroma through than the luma (a cheap modulator's filters).

**Looks like:** The colour shifted against the outlines: late (positive) bleeds it to the right of objects, early to the left.

**Cause:** A cheap modulator's filters delaying the chroma band more than the luma.

*default 0 ns · typical -50–200 ns*

| Value | What you see |
|---|---|
| -150 ns | colour leading the outlines |
| 50 ns | a VCR's: barely visible |
| 150 ns | colour a couple of pixels right: a console's RF box |
| 300 ns | colour fringes to the right of everything |

![Chroma delay at 300 ns](impairments/signal-rf-chroma_delay_ns.jpg)
*Chroma delay at 300 ns.*

### Chroma level (`chroma_level_db`)

The modulator's gain on the chroma band.

**Looks like:** Paler colour (negative) or stronger, garish colour (positive).

**Cause:** A modulator's response sloping across the band: often down at the colour.

*default 0 dB · typical -3–2 dB*

| Value | What you see |
|---|---|
| -6 dB | washed out |
| -2 dB | slightly pale: a console's RF box |
| 0 dB | right |
| 4 dB | garish colour |

![Chroma level at -6 dB](impairments/signal-rf-chroma_level_db.jpg)
*Chroma level at -6 dB.*

### Sound modulation (`sound_noise`)

Programme-like modulation of the sound carrier (FM, or AM on L), as r.m.s. deviation against a third of the peak, on top of any audio wired in. It shows in the picture only where the sound carrier reaches it (tuned high, an envelope detector).

**Looks like:** Nothing on a well-tuned set; tuned high, or on an envelope detector, a fine pattern over the picture that moves with the sound.

**Cause:** The programme's sound, on its carrier just above the picture's.

*default 0 % · typical 0–50 %*

| Value | What you see |
|---|---|
| 10 % | quiet speech |
| 30 % | a broadcast's ordinary level |
| 80 % | loud music |

### Sound buzz (`sound_buzz`)

The picture leaking into the sound modulator (a cheap modulator's buzz): each line's level deviates the sound carrier, at the field rate and with the picture.

**Looks like:** A buzz on the sound at the field rate that changes with the picture (bright scenes buzz louder); on the picture only where the sound carrier reaches it.

**Cause:** The picture leaking into a cheap modulator's sound oscillator.

*default 0 % · typical 0–30 %*

| Value | What you see |
|---|---|
| 5 % | a VCR's faint buzz |
| 30 % | a console's RF box: obvious buzz |
| 80 % | a loud buzz |

### Ghosts (`ghosts`)

How many echoes (multipath: reflections off buildings and hills), up to four.

**Looks like:** Fainter copies of the picture to its right (an echo arriving later), each its own distance and strength: outlines doubled or smeared.

**Cause:** Multipath: the signal also arriving by reflection off buildings, hills or aircraft, or (a pre-ghost) leaking into a cable ahead of the cable feed.

*default 0*

| Value | What you see |
|---|---|
| 1 | one ghost |
| 2 | two: a city street |
| 4 | many: outlines smeared over a wide area |

![Ghosts at 4](impairments/signal-rf-ghosts.jpg)
*Ghosts at 4.*

### Ghost 1 delay (`ghost1_delay_us`)

How much later the echo arrives (negative: earlier, a pre-ghost from pickup ahead of a cable feed).

**Looks like:** How far right of the picture the ghost sits: about 14 pixels per µs on a 720-wide picture (left, for a pre-ghost).

**Cause:** Where the reflection comes from: each µs of delay is 300 m more path; its strength and phase are what it bounced off and the aerial's pattern.

*default 2 µs · typical -1–20 µs*

| Value | What you see |
|---|---|
| -1 µs | a pre-ghost just left of edges |
| 0.5 µs | a smear right of edges |
| 2 µs | a ghost about 30 pixels right |
| 12 µs | a distinct second picture well to the right |
| 35 µs | a ghost most of the way across |

![Ghost 1 delay at 35 µs, with Ghosts 1](impairments/signal-rf-ghost1_delay_us.jpg)
*Ghost 1 delay at 35 µs, with Ghosts 1.*

### Ghost 1 level (`ghost1_db`)

The echo's level against the direct signal.

**Looks like:** How strong the ghost is against the picture.

**Cause:** Where the reflection comes from: each µs of delay is 300 m more path; its strength and phase are what it bounced off and the aerial's pattern.

*default -10 dB · typical -30–-6 dB*

| Value | What you see |
|---|---|
| -30 dB | faint, on sharp edges only |
| -20 dB | a visible ghost |
| -10 dB | a clear second picture |
| -3 dB | almost as strong: a double picture, the colour unstable |

![Ghost 1 level at -3 dB, with Ghosts 1](impairments/signal-rf-ghost1_db.jpg)
*Ghost 1 level at -3 dB, with Ghosts 1.*

### Ghost 1 phase (`ghost1_phase_deg`)

The echo's carrier phase: 0° a positive ghost, 180° a negative one, ±90° an edge-like one.

**Looks like:** The ghost's polarity: like the picture (0°), light and dark swapped (180°), or an outline of the edges (±90°).

**Cause:** Where the reflection comes from: each µs of delay is 300 m more path; its strength and phase are what it bounced off and the aerial's pattern.

*default 0 °*

| Value | What you see |
|---|---|
| -90 ° | an outline of the edges |
| 0 ° | a positive ghost, like the picture |
| 90 ° | an outline, the other way round |
| 180 ° | a negative ghost |

![Ghost 1 phase at 180 °, with Ghosts 1](impairments/signal-rf-ghost1_phase_deg.jpg)
*Ghost 1 phase at 180 °, with Ghosts 1.*

### Interference (`interference`)

Another station, received alongside: it adds an `interferer` input for its RF signal (made by its own signal.rf, whose strength sets how strong it is).

**Looks like:** On the same channel: horizontal bars (venetian blinds) drifting through the picture, the other station's picture faintly over it. Next to it: a fine herringbone from the neighbour's carriers.

**Cause:** A distant transmitter on the same channel coming in under lifted conditions (high pressure, summer evenings), or a strong station on the neighbouring channel.

*default none · options: None; Co-channel: another station on this channel (venetian blinds); Upper adjacent: the channel above (its vision carrier); Lower adjacent: the channel below (its sound carrier)*

### Interferer offset (`interferer_offset_khz`)

The other station's carrier against its nominal place: a co-channel one at 1 kHz makes about 17–20 blinds per field; 10 kHz (a precision offset) makes them fine.

**Looks like:** How far apart the two carriers are: it sets how many blinds and how fine.

**Cause:** Transmitters on a shared channel were offset by a few kHz on purpose, so the bars are fine and less visible; a precision offset made them finer still.

*default 1 kHz · typical -20–20 kHz*

| Value | What you see |
|---|---|
| 0 kHz | in step: no bars, the other picture faint and still |
| 1 kHz | coarse bars (17–20 a field) drifting slowly |
| 10 kHz | fine bars: a precision offset |
| 30 kHz | a fine pattern |

### Interferer timing (`interferer_timing_lines`)

How late the other station's fields run: an unsynchronised station's sync and blanking cross the picture.

**Looks like:** Where the other station's field starts against ours: its sync and blanking show as a dark bar across the picture, which rolls if the stations aren't locked.

**Cause:** Two stations' fields are never in step unless they share a sync source.

*default 0 lines*

| Value | What you see |
|---|---|
| 0 lines | in step: its blanking hidden in ours |
| 25 lines | its blanking bar near the top |
| 150 lines | its blanking bar across the middle |

### Impulse noise (`impulse_rate_hz`)

Impulses picked up by the antenna, per second (0: none).

**Looks like:** Specks and short streaks flashing up all over the picture.

**Cause:** Electrical sparks near the aerial: car and moped ignitions, motors with brushes, thermostats, electric fences.

*default 0 Hz · typical 0–500 Hz · 0 Hz: none*

| Value | What you see |
|---|---|
| 10 Hz | a speck now and then |
| 100 Hz | a couple of specks a field: a passing car |
| 500 Hz | a sprinkle of specks in every field |
| 2000 Hz | dozens of specks a field |

![Impulse noise at 2000 Hz, with Impulse level 75 dBµV](impairments/signal-rf-impulse_rate_hz.jpg)
*Impulse noise at 2000 Hz, with Impulse level 75 dBµV.*

### Impulse level (`impulse_dbuv`)

The impulses' r.m.s. peak at the receiver's input.

**Looks like:** How strong the impulses are against the signal: faint specks to streaks that knock the sync.

**Cause:** How close and how strong the source of the sparks is.

*default 60 dBµV · typical 40–80 dBµV*

| Value | What you see |
|---|---|
| 40 dBµV | lost under a 70 dBµV signal |
| 60 dBµV | faint dots |
| 80 dBµV | clear dots and dashes |

![Impulse level at 40 dBµV, with Impulse noise 2000 Hz](impairments/signal-rf-impulse_dbuv.jpg)
*Impulse level at 40 dBµV, with Impulse noise 2000 Hz.*

### Impulse width (`impulse_us`)

Each impulse's width.

**Looks like:** How long each impulse is: dots, dashes or streaks.

**Cause:** The spark's length, and how the receiver's IF rings with it.

*default 0.3 µs · typical 0.1–1 µs*

| Value | What you see |
|---|---|
| 0.1 µs | dots |
| 0.3 µs | short dashes |
| 2 µs | streaks |

![Impulse width at 2 µs, with Impulse level 80 dBµV, Impulse noise 2000 Hz](impairments/signal-rf-impulse_us.jpg)
*Impulse width at 2 µs, with Impulse level 80 dBµV, Impulse noise 2000 Hz.*

### Impulse source (`impulse_source`)

What makes them: ignition (random), or an appliance (in bands near the mains peaks, still on 625 lines and creeping on 525).

**Looks like:** Ignition: specks at random all over. An appliance: bands of specks at the mains peaks, standing still on 625 lines and creeping up or down on 525.

**Cause:** A car's ignition, or a mains appliance with a brushed motor (a hair dryer, a drill).

*default ignition · options: Ignition (car engines: random clicks); Appliance (motors, dimmers: bands near the mains peaks)*

### Level change (`level_change_db`)

Gain (or, negative, loss) on the way, after everything else: a splitter, a long cable, an amplifier.

**Looks like:** Like a change of signal strength: a loss adds snow, a gain can overload the tuner.

**Cause:** What lies between the aerial and the set: a splitter (−4 dB a way), a long cable, an amplifier.

*default 0 dB · typical -20–10 dB*

| Value | What you see |
|---|---|
| -30 dB | a heavy loss: deep snow |
| -8 dB | a four-way splitter: more snow on a weak signal |
| 0 dB | nothing |
| 15 dB | an amplifier |

![Level change at -30 dB](impairments/signal-rf-level_change_db.jpg)
*Level change at -30 dB.*

Ghost 2 delay, Ghost 3 delay, Ghost 4 delay: as Ghost 1 delay.

Ghost 2 level, Ghost 3 level, Ghost 4 level: as Ghost 1 level.

Ghost 2 phase, Ghost 3 phase, Ghost 4 phase: as Ghost 1 phase.

### Simple mode

Each scale sets a group of the settings above, from 0 (pristine) to 7; `--set NODE.SCALE=LEVEL` on the command line.

**Reception** (`reception`): The signal's strength at the set: from a local transmitter to a fringe area.

| Level | What you see | Settings |
|---|---|---|
| 0 Local | A strong local signal: clean. | Signal strength 80 dBµV |
| 1 Roof aerial | Clean but for faint grain: a good roof aerial. | Signal strength 70 dBµV |
| 2 Good | Light grain. | Signal strength 63 dBµV |
| 3 Fair | Grain you notice. | Signal strength 57 dBµV |
| 4 Weak | Snow you notice. | Signal strength 50 dBµV |
| 5 Poor | Heavy snow, the colour still on. | Signal strength 45 dBµV |
| 6 Fringe | Heavy snow, the colour about to go. | Signal strength 38 dBµV |
| 7 Lost | Deep in snow, no colour: a fringe area on rabbit ears. | Signal strength 30 dBµV |

**Ghosting** (`ghosting`): Reflections arriving after the direct signal: how many, and how strong.

| Level | What you see | Settings |
|---|---|---|
| 0 None | No ghosts. | Ghosts 0 |
| 1 Faint | A faint ghost on sharp edges. | Ghosts 1, Ghost 1 delay 2 µs, Ghost 1 level -30 dB |
| 2 Slight | A faint ghost about 30 pixels right. | Ghosts 1, Ghost 1 delay 2 µs, Ghost 1 level -25 dB |
| 3 Visible | A visible ghost about 30 pixels right. | Ghosts 1, Ghost 1 delay 2 µs, Ghost 1 level -20 dB |
| 4 Clear | A clear ghost, and a fainter one further right. | Ghosts 2, Ghost 1 delay 2 µs, Ghost 1 level -15 dB, Ghost 2 delay 5 µs, Ghost 2 level -24 dB |
| 5 Strong | A clear second picture, and another ghost. | Ghosts 2, Ghost 1 delay 2 µs, Ghost 1 level -10 dB, Ghost 2 delay 5 µs, Ghost 2 level -18 dB |
| 6 City street | Three ghosts: a city street. | Ghosts 3, Ghost 1 delay 2 µs, Ghost 1 level -8 dB, Ghost 2 delay 5 µs, Ghost 2 level -14 dB, Ghost 3 delay 12 µs, Ghost 3 level -20 dB |
| 7 Ruined | Four ghosts, the outlines smeared over a wide area, the colour unstable. | Ghosts 4, Ghost 1 delay 2 µs, Ghost 1 level -5 dB, Ghost 2 delay 5 µs, Ghost 2 level -10 dB, Ghost 3 delay 12 µs, Ghost 3 level -14 dB, Ghost 4 delay 25 µs, Ghost 4 level -18 dB |

**Electrical noise** (`electrical_noise`): Impulse noise from cars and appliances near the aerial: how often, and how strong.

| Level | What you see | Settings |
|---|---|---|
| 0 None | No impulse noise. | Impulse noise none |
| 1 Rare | A faint speck now and then. | Impulse noise 10 Hz, Impulse level 60 dBµV |
| 2 Occasional | Faint specks every second or so. | Impulse noise 30 Hz, Impulse level 60 dBµV |
| 3 Passing car | A couple of specks a field: a passing car. | Impulse noise 100 Hz, Impulse level 65 dBµV |
| 4 Busy | A sprinkle of dots in every field. | Impulse noise 300 Hz, Impulse level 70 dBµV |
| 5 Noisy | Dots and dashes in every field. | Impulse noise 600 Hz, Impulse level 72 dBµV |
| 6 Very noisy | Dozens of dots and dashes a field. | Impulse noise 1200 Hz, Impulse level 76 dBµV |
| 7 Ruined | A hail of dots and dashes: a busy road next to the aerial. | Impulse noise 2000 Hz, Impulse level 80 dBµV |

**Modulator** (`modulator`): The modulator's quality: over-modulation, the colour's delay and level, and buzz on the sound. Levels 2 and 4 are the VCR's and the console's.

| Level | What you see | Settings |
|---|---|---|
| 0 Clean | A transmitter's: right. | Video gain 0 dB, Chroma delay 0 ns, Chroma level 0 dB, Sound buzz 0 % |
| 1 Good | Practically right; the faintest buzz. | Video gain 0 dB, Chroma delay 20 ns, Chroma level -0.5 dB, Sound buzz 2 % |
| 2 VCR | A VCR's RF output: the colour barely late, a faint buzz. | Video gain 0 dB, Chroma delay 50 ns, Chroma level -1 dB, Sound buzz 5 % |
| 3 Cheap | Light colours a little washed out, the colour a pixel late. | Video gain 1 dB, Chroma delay 80 ns, Chroma level -1.5 dB, Sound buzz 10 % |
| 4 Console | A console's RF box: light colours washing out, the colour a couple of pixels right and pale; obvious buzz. | Video gain 2 dB, Chroma delay 150 ns, Chroma level -2 dB, Sound buzz 30 % |
| 5 Poor | Whites flattening, the colour late and pale; loud buzz. | Video gain 3 dB, Chroma delay 200 ns, Chroma level -3 dB, Sound buzz 45 % |
| 6 Bad | Light colours flattened, colour fringes right of everything. | Video gain 4 dB, Chroma delay 250 ns, Chroma level -4 dB, Sound buzz 60 % |
| 7 Ruined | Light colours flattened to white, the colour washed out and well right; a loud buzz. | Video gain 5 dB, Chroma delay 300 ns, Chroma level -6 dB, Sound buzz 80 % |

### Presets

| Preset | What it recreates |
|---|---|
| Broadcast transmitter (`transmitter`) | A TV station received well on a roof aerial: a strong, clean signal. |
| VCR RF out (`vcr`) | A VCR's RF output on channel 36 or 3: a slight colour delay and a touch of buzz. |
| Console or computer RF modulator (`console`) | A games console's or home computer's RF box: over-modulated, its colour late and weak, buzz on the sound. |
| Rabbit ears in town (`rabbit_ears`) | A set-top aerial among buildings: some snow and two ghosts. |
| Fringe area (`fringe`) | Far from the transmitter: deep snow, the colour coming and going. |
| Busy road (`ignition`) | A road outside the window: passing cars' ignitions spatter the picture with specks. |
| Hair dryer next door (`appliance`) | A brushed motor nearby (a hair dryer, a drill): bands of specks at the mains peaks. |


<a id="signal-composite"></a>

## Composite (`signal.composite`)

Composite video (CVBS): encodes a YPbPr or RGB signal as NTSC or PAL with realistic filters, setup, burst and errors, or applies level, chroma, bandwidth and noise errors to a composite or S-Video signal.

### Luma bandwidth (`luma_bandwidth`)

−3 dB bandwidth of luma (0: as it comes). On a composite input it limits the whole signal, as a long cable or a narrow link would.

**Looks like:** Softer outlines and less fine detail as it falls.

**Cause:** A narrow link or a long cable, a cheap encoder's filter.

*default 0 MHz · typical 3–5.5 MHz · 0 MHz: as it comes*

| Value | What you see |
|---|---|
| 2 MHz | very soft |
| 3 MHz | soft: a VCR's |
| 4.2 MHz | an NTSC broadcast's |
| 5.5 MHz | a PAL broadcast's |

![Luma bandwidth at 2 MHz](impairments/signal-composite-luma_bandwidth.jpg)
*Luma bandwidth at 2 MHz.*

### Video level (`video_level`)

Gain of the active video against blanking.

**Looks like:** Contrast: too low, a dim, flat picture; too high, whites clip and glare.

**Cause:** An encoder or a link's amplifier set wrong or drifted, or a cable's loss.

*default 100 % · typical 90–110 %*

| Value | What you see |
|---|---|
| 70 % | dim and flat |
| 90 % | a little dull |
| 100 % | right |
| 120 % | glaring whites, clipping |

![Video level at 70 %](impairments/signal-composite-video_level.jpg)
*Video level at 70 %.*

### Black level (`black_level`)

Black level offset.

**Looks like:** Brightness: raised, blacks go grey and washed out; lowered, shadows crush to black.

**Cause:** A wrong setup or pedestal, or a clamp that drifted.

*default 0 IRE · typical -5–5 IRE*

| Value | What you see |
|---|---|
| -10 IRE | shadows crushed |
| -3 IRE | slightly dark |
| 3 IRE | slightly milky blacks |
| 10 IRE | grey, washed-out blacks |

![Black level at -10 IRE](impairments/signal-composite-black_level.jpg)
*Black level at -10 IRE.*

### Chroma level (`chroma_level`)

Chroma gain against the burst (saturation).

**Looks like:** Saturation: pale colour, or strong colour that smears and bleeds.

**Cause:** The encoder's colour gain, or a link's response falling (or peaking) at the subcarrier.

*default 100 % · typical 80–120 %*

| Value | What you see |
|---|---|
| 50 % | washed out |
| 80 % | slightly pale |
| 100 % | right |
| 130 % | oversaturated, reds bleeding |

![Chroma level at 50 %](impairments/signal-composite-chroma_level.jpg)
*Chroma level at 50 %.*

### Chroma phase (`hue`)

Chroma phase against the burst: a hue error on NTSC; on PAL the V switch turns it into a saturation loss (or Hanover bars on a simple decoder).

**Looks like:** On NTSC, every colour turned: skin goes green or purple. On PAL the decoder cancels it to a loss of saturation (or Hanover bars on a simple decoder).

**Cause:** Differential delays and phase shifts in the path: the reason NTSC sets had a tint control.

*default 0 ° · typical -10–10 °*

| Value | What you see |
|---|---|
| -20 ° | NTSC: faces purple; PAL: 6% paler |
| -5 ° | NTSC: a slight tint; PAL: nothing |
| 5 ° | NTSC: a slight tint the other way |
| 20 ° | NTSC: faces green; PAL: 6% paler |

### Chroma/luma delay (`chroma_delay`)

Chroma later than luma (negative: earlier), as unequal filter delays in an encoder or link gave: colour bleeds to one side of edges. The hue stays.

**Looks like:** The colour shifted sideways against the outlines: a fringe on one side of edges.

**Cause:** Unequal delays of the encoder's or the link's luma and chroma filters.

*default 0 ns · typical -150–150 ns*

| Value | What you see |
|---|---|
| -150 ns | colour leading the outlines |
| 50 ns | hardly visible |
| 150 ns | colour a couple of pixels right |
| 500 ns | colour well off the outlines |

![Chroma/luma delay at 500 ns](impairments/signal-composite-chroma_delay.jpg)
*Chroma/luma delay at 500 ns.*

### Burst level (`burst_level`)

Burst gain.

**Looks like:** Nothing on a decoder with ACC, which scales the colour by the burst: a weak burst gives strong colour and a strong one weak; too weak and the colour killer turns the colour off.

**Cause:** An encoder's burst level set wrong, or the colour band's level changed after it.

*default 100 % · typical 80–120 %*

| Value | What you see |
|---|---|
| 15 % | the colour killed |
| 60 % | oversaturated colour |
| 100 % | right |
| 150 % | pale colour |

![Burst level at 15 %](impairments/signal-composite-burst_level.jpg)
*Burst level at 15 %.*

### Sync level (`sync_level`)

Sync gain.

**Looks like:** Usually nothing: decoders lock on little sync. With noise or a VCR's timing errors as well, a weak sync makes the picture tear or lose lock.

**Cause:** A distribution amplifier or processing amp that clipped or boosted the sync.

*default 100 % · typical 90–110 %*

| Value | What you see |
|---|---|
| 30 % | a clean signal still locks; a noisy one tears |
| 70 % | low, no visible change |
| 100 % | right |
| 130 % | high, no visible change |

### Noise (SNR) (`snr_db`)

Unweighted signal-to-noise ratio in the video band (4.2 MHz on 525 lines, 5.0 on 625); 0 adds no noise.

**Looks like:** Fine moving grain over the whole picture, and coloured blotches in flat areas.

**Cause:** Every amplifier, cable and stage on the way adds a little noise.

*default 0 dB · typical 35–60 dB · 0 dB: no noise*

| Value | What you see |
|---|---|
| 30 dB | very grainy |
| 40 dB | grain you notice: an old VCR's output |
| 50 dB | faint grain in flat areas |
| 60 dB | clean: a studio |

![Noise (SNR) at 30 dB](impairments/signal-composite-snr_db.jpg)
*Noise (SNR) at 30 dB.*

### Simple mode

Each scale sets a group of the settings above, from 0 (pristine) to 7; `--set NODE.SCALE=LEVEL` on the command line.

**Signal quality** (`quality`): The link's noise and colour timing, from a studio feed to a tired VCR's output.

| Level | What you see | Settings |
|---|---|---|
| 0 Studio | A clean signal. | Noise (SNR) no noise, Chroma/luma delay 0 ns |
| 1 Good | Practically clean. | Noise (SNR) 55 dB, Chroma/luma delay 0 ns |
| 2 Broadcast | Faint grain in flat areas. | Noise (SNR) 50 dB, Chroma/luma delay 20 ns |
| 3 Consumer | Faint grain over the picture. | Noise (SNR) 46 dB, Chroma/luma delay 50 ns |
| 4 VCR | Grain you notice: an old VCR's output. | Noise (SNR) 42 dB, Chroma/luma delay 80 ns |
| 5 Old VCR | Grain you notice, the colour a pixel off the outlines. | Noise (SNR) 40 dB, Chroma/luma delay 120 ns |
| 6 Poor | Grainy, the colour a couple of pixels right. | Noise (SNR) 35 dB, Chroma/luma delay 150 ns |
| 7 Ruined | Very grainy, the colour well off the outlines. | Noise (SNR) 30 dB, Chroma/luma delay 250 ns |

**Bandwidth** (`bandwidth`): How much detail luma and the colour keep, from a broadcast encoder's to a toy's. The colour's applies when the node encodes; on a composite input the luma bandwidth limits the whole signal, the colour's subcarrier too.

| Level | What you see | Settings |
|---|---|---|
| 0 Full | Luma as it comes, the colour at 1.3 MHz: most encoders. | Luma bandwidth as it comes, Chroma bandwidth 1.3 MHz |
| 1 Broadcast | A PAL broadcast's luma: fine detail just softened. | Luma bandwidth 5 MHz, Chroma bandwidth 1.3 MHz |
| 2 NTSC broadcast | An NTSC broadcast's luma; slightly soft. | Luma bandwidth 4.2 MHz, Chroma bandwidth 1.3 MHz |
| 3 Consumer | Slightly soft, the colour a little smeared. | Luma bandwidth 3.8 MHz, Chroma bandwidth 1 MHz |
| 4 Soft | Soft outlines, smeared colour. | Luma bandwidth 3.2 MHz, Chroma bandwidth 0.8 MHz |
| 5 VCR-like | A VCR's playback: soft, the colour smeared well past the outlines. | Luma bandwidth 3 MHz, Chroma bandwidth 0.5 MHz |
| 6 Blurry | Blurry, the colour in broad smears. | Luma bandwidth 2.2 MHz, Chroma bandwidth 0.4 MHz |
| 7 Very blurry | Very soft, the colour only in large areas. | Luma bandwidth 1.5 MHz, Chroma bandwidth 0.3 MHz |

### Presets

| Preset | What it recreates |
|---|---|
| Consumer encoder (equiband 1.3 MHz) (`consumer`) | The encoder chip in a VCR, camcorder, console or computer: equiband colour, no luma filtering. |
| NTSC broadcast encoder (I/Q 1.3/0.5 MHz, 4.2 MHz luma, notch) (`broadcast_ntsc`) | An NTSC studio encoder by the book: wide I and narrow Q, luma cut at 4.2 MHz and notched under the colour. |
| PAL broadcast encoder (1.3 MHz, 5.0 MHz luma, notch) (`broadcast_pal`) | A PAL studio encoder: luma cut at 5 MHz and notched under the colour, against cross-colour. |
| Budget encoder (0.6 MHz chroma, 3 MHz luma) (`budget`) | A cheap encoder (an early home computer, a toy camera): soft luma and smeared colour. |


<a id="signal-svideo"></a>

## S-Video (`signal.svideo`)

S-Video (Y/C): encodes a YPbPr or RGB signal as NTSC or PAL with luma and chroma kept apart, or applies level, chroma, bandwidth and noise errors to an S-Video signal.

Luma bandwidth, Video level, Black level, Chroma level, Chroma phase, Chroma/luma delay, Burst level, Sync level, Noise (SNR): as on [Composite](#signal-composite).

### Simple mode

Each scale sets a group of the settings above, from 0 (pristine) to 7; `--set NODE.SCALE=LEVEL` on the command line.

**Signal quality** (`quality`): The link's noise and colour timing, from a studio feed to a tired VCR's output.

| Level | What you see | Settings |
|---|---|---|
| 0 Studio | A clean signal. | Noise (SNR) no noise, Chroma/luma delay 0 ns |
| 1 Good | Practically clean. | Noise (SNR) 55 dB, Chroma/luma delay 0 ns |
| 2 Broadcast | Faint grain in flat areas. | Noise (SNR) 50 dB, Chroma/luma delay 20 ns |
| 3 Consumer | Faint grain over the picture. | Noise (SNR) 46 dB, Chroma/luma delay 50 ns |
| 4 VCR | Grain you notice: an old VCR's output. | Noise (SNR) 42 dB, Chroma/luma delay 80 ns |
| 5 Old VCR | Grain you notice, the colour a pixel off the outlines. | Noise (SNR) 40 dB, Chroma/luma delay 120 ns |
| 6 Poor | Grainy, the colour a couple of pixels right. | Noise (SNR) 35 dB, Chroma/luma delay 150 ns |
| 7 Ruined | Very grainy, the colour well off the outlines. | Noise (SNR) 30 dB, Chroma/luma delay 250 ns |

**Bandwidth** (`bandwidth`): How much detail luma and the colour keep, from a broadcast encoder's to a toy's. The colour's applies when the node encodes; on a composite input the luma bandwidth limits the whole signal, the colour's subcarrier too.

| Level | What you see | Settings |
|---|---|---|
| 0 Full | Luma as it comes, the colour at 1.3 MHz: most encoders. | Luma bandwidth as it comes, Chroma bandwidth 1.3 MHz |
| 1 Broadcast | A PAL broadcast's luma: fine detail just softened. | Luma bandwidth 5 MHz, Chroma bandwidth 1.3 MHz |
| 2 NTSC broadcast | An NTSC broadcast's luma; slightly soft. | Luma bandwidth 4.2 MHz, Chroma bandwidth 1.3 MHz |
| 3 Consumer | Slightly soft, the colour a little smeared. | Luma bandwidth 3.8 MHz, Chroma bandwidth 1 MHz |
| 4 Soft | Soft outlines, smeared colour. | Luma bandwidth 3.2 MHz, Chroma bandwidth 0.8 MHz |
| 5 VCR-like | A VCR's playback: soft, the colour smeared well past the outlines. | Luma bandwidth 3 MHz, Chroma bandwidth 0.5 MHz |
| 6 Blurry | Blurry, the colour in broad smears. | Luma bandwidth 2.2 MHz, Chroma bandwidth 0.4 MHz |
| 7 Very blurry | Very soft, the colour only in large areas. | Luma bandwidth 1.5 MHz, Chroma bandwidth 0.3 MHz |

### Presets

| Preset | What it recreates |
|---|---|
| Consumer encoder (equiband 1.3 MHz) (`consumer`) | The encoder chip in a VCR, camcorder, console or computer: equiband colour, no luma filtering. |
| NTSC broadcast encoder (I/Q 1.3/0.5 MHz, 4.2 MHz luma, notch) (`broadcast_ntsc`) | An NTSC studio encoder by the book: wide I and narrow Q, luma cut at 4.2 MHz and notched under the colour. |
| PAL broadcast encoder (1.3 MHz, 5.0 MHz luma, notch) (`broadcast_pal`) | A PAL studio encoder: luma cut at 5 MHz and notched under the colour, against cross-colour. |
| Budget encoder (0.6 MHz chroma, 3 MHz luma) (`budget`) | A cheap encoder (an early home computer, a toy camera): soft luma and smeared colour. |


<a id="signal-ypbpr"></a>

## YPbPr (`signal.ypbpr`)

Component YPbPr: converts a YPbPr or RGB signal (BT.601 on SD, BT.709 on HD) to N10, Betacam or MII levels and any sync, with per-channel bandwidth, skew and gain, cable loss and noise.

### Y bandwidth (`y_bandwidth`)

−3 dB bandwidth of the channel (0: as it comes).

**Looks like:** The channel goes soft: on Y the picture's detail, on a colour channel its edges smear.

**Cause:** A narrow link, a format's playback (Betacam SP's colour), a long cable.

*default 0 MHz · 0 MHz: as it comes*

| Value | What you see |
|---|---|
| 1.5 MHz | very soft: Betacam SP's colour difference |
| 4 MHz | soft |
| 5.75 MHz | an SD link's full band |

![Y bandwidth at 1.5 MHz](impairments/signal-ypbpr-y_bandwidth.jpg)
*Y bandwidth at 1.5 MHz.*

### Y delay (`y_delay`)

Delay of the channel (negative: earlier). A difference between channels is skew: colour fringes on one side of edges.

**Looks like:** Skew: the channel arrives early or late against the others, so colour fringes on one side of edges.

**Cause:** Cables of unequal length (about 5 ns a metre), or unmatched filters.

*default 0 ns · typical -50–50 ns*

| Value | What you see |
|---|---|
| -100 ns | fringes on the other side |
| 20 ns | unnoticeable |
| 50 ns | fine fringes on sharp edges |
| 150 ns | colour fringes a couple of pixels wide |

![Y delay at 150 ns](impairments/signal-ypbpr-y_delay.jpg)
*Y delay at 150 ns.*

### Y gain (`y_gain`)

Gain of the whole channel, its sync too.

**Looks like:** One channel too strong or weak: on Y the contrast, on a colour channel a colour cast over the whole picture.

**Cause:** A misadjusted or failing amplifier, a poor connection, a wrong termination.

*default 100 % · typical 90–110 %*

| Value | What you see |
|---|---|
| 50 % | a strong cast: a channel on half |
| 90 % | a slight cast |
| 100 % | right |
| 200 % | unterminated: twice the level |

![Y gain at 200 %](impairments/signal-ypbpr-y_gain.jpg)
*Y gain at 200 %.*

### Link bandwidth (`link_bandwidth`)

Every channel's bandwidth as a share of the standard's (5.5 MHz for Y on SD, 30 MHz on HD, half that for Pb and Pr), so it means the same on any raster; 100 %: as it comes. A channel's own bandwidth, where narrower, applies instead.

**Looks like:** The whole picture goes soft, its colour edges first: Pb and Pr (or the colour in R, G and B) carry less detail than Y to begin with.

**Cause:** A narrow link: a cheap switcher or distribution amplifier, a consumer player's component output, a format's playback.

*default 100 % · 100 %: as it comes*

| Value | What you see |
|---|---|
| 20 % | very soft: only large shapes stay sharp |
| 40 % | like a VCR's playback |
| 60 % | soft: small text blurred |
| 85 % | fine detail just softened |

![Link bandwidth at 20 %](impairments/signal-ypbpr-link_bandwidth.jpg)
*Link bandwidth at 20 %.*

### Cable (`cable`)

The coax the signal runs through: its loss grows as √f, so long runs soften edges and leave a slow tail after them.

**Looks like:** How lossy the cable is per metre: thin cable softens the picture soonest.

**Cause:** Studio RG-6, ordinary RG-59, or the thin coax of a consumer lead.

*default rg59 · options: RG-59 (studio video coax); RG-6 (low-loss); Thin consumer RCA lead*

### Cable length (`cable_length`)

Length of the cable (0: none).

**Looks like:** Edges soften and smear to the right, with a slow tail after them; the longer the cable, the more.

**Cause:** Coax loses more at high frequencies (as √f): long runs in a studio or a building.

*default 0 m · typical 1–100 m · 0 m: none*

| Value | What you see |
|---|---|
| 10 m | unnoticeable |
| 50 m | hardly noticeable on SD |
| 100 m | a little softer: a long studio run |
| 300 m | smeared, with tails |

![Cable length at 300 m](impairments/signal-ypbpr-cable_length.jpg)
*Cable length at 300 m.*

### Noise (SNR) (`snr_db`)

Unweighted signal-to-noise ratio of each channel against black-to-white, over 5.75 MHz on SD and 30 MHz on HD; 0 adds no noise.

**Looks like:** Fine moving grain; on the colour channels, coloured blotches.

**Cause:** Every amplifier, cable and stage on the way adds a little noise.

*default 0 dB · typical 40–65 dB · 0 dB: no noise*

| Value | What you see |
|---|---|
| 35 dB | grainy |
| 45 dB | fine grain in flat areas |
| 60 dB | practically clean |

![Noise (SNR) at 35 dB](impairments/signal-ypbpr-snr_db.jpg)
*Noise (SNR) at 35 dB.*

Pb bandwidth, Pr bandwidth: as Y bandwidth.

Pb delay, Pr delay: as Y delay.

Pb gain, Pr gain: as Y gain.

### Simple mode

Each scale sets a group of the settings above, from 0 (pristine) to 7; `--set NODE.SCALE=LEVEL` on the command line.

**Link quality** (`quality`): The cable's length and the link's noise, from a patch lead to a long, noisy run.

| Level | What you see | Settings |
|---|---|---|
| 0 Studio | No cable loss, no noise. | Cable length none, Noise (SNR) no noise |
| 1 Short run | Ten metres of cable: unnoticeable. | Cable length 10 m, Noise (SNR) no noise |
| 2 Patched | Practically clean. | Cable length 25 m, Noise (SNR) 60 dB |
| 3 Long run | Hardly noticeable on SD. | Cable length 50 m, Noise (SNR) 55 dB |
| 4 Very long | A little softer: a long studio run; faint grain. | Cable length 100 m, Noise (SNR) 50 dB |
| 5 Poor | Softer, fine grain in flat areas. | Cable length 150 m, Noise (SNR) 45 dB |
| 6 Bad | Soft with tails, grainy. | Cable length 220 m, Noise (SNR) 40 dB |
| 7 Ruined | Smeared, with tails; grainy. | Cable length 300 m, Noise (SNR) 35 dB |

**Bandwidth** (`bandwidth`): How much horizontal detail the link keeps, on every channel: the standard's full band down to a fifth of it, on SD and HD alike.

| Level | What you see | Settings |
|---|---|---|
| 0 Full | As it comes. | Link bandwidth as it comes |
| 1 Fine | Fine detail just softened. | Link bandwidth 85 % |
| 2 Slightly soft | Slightly soft fine detail. | Link bandwidth 70 % |
| 3 Soft | Soft: small text and fine detail blurred. | Link bandwidth 60 % |
| 4 Softer | Soft outlines; colour edges a little smeared. | Link bandwidth 50 % |
| 5 VCR-like | Like a VCR's playback: soft outlines, little fine detail, smeared colour. | Link bandwidth 40 % |
| 6 Blurry | Blurry outlines, the colour bleeding past them. | Link bandwidth 30 % |
| 7 Very blurry | Very soft: only large shapes stay sharp. | Link bandwidth 20 % |

### Presets

| Preset | What it recreates |
|---|---|
| 100 m of RG-59 (`long_cable`) | A long run of ordinary coax: the high frequencies roll off, so fine detail and edges soften. |
| Betacam SP playback (4.1 MHz Y, 1.5 MHz Pb/Pr) (`betacam_sp`) | A Betacam SP deck's component output: luma to 4.1 MHz, colour difference to 1.5 MHz. |


<a id="signal-rgb"></a>

## RGB (`signal.rgb`)

Component RGB at 700 mV: converts a YPbPr or RGB signal, with embedded, sync-on-green, separate (RGBS) or H and V (RGBHV) sync, per-channel bandwidth, skew and gain, cable loss and noise.

R bandwidth, G bandwidth, B bandwidth: as [YPbPr](#signal-ypbpr)'s Y bandwidth.

R delay, G delay, B delay: as [YPbPr](#signal-ypbpr)'s Y delay.

R gain, G gain, B gain: as [YPbPr](#signal-ypbpr)'s Y gain.

Link bandwidth, Cable, Cable length, Noise (SNR): as on [YPbPr](#signal-ypbpr).

### Simple mode

Each scale sets a group of the settings above, from 0 (pristine) to 7; `--set NODE.SCALE=LEVEL` on the command line.

**Link quality** (`quality`): The cable's length and the link's noise, from a patch lead to a long, noisy run.

| Level | What you see | Settings |
|---|---|---|
| 0 Studio | No cable loss, no noise. | Cable length none, Noise (SNR) no noise |
| 1 Short run | Ten metres of cable: unnoticeable. | Cable length 10 m, Noise (SNR) no noise |
| 2 Patched | Practically clean. | Cable length 25 m, Noise (SNR) 60 dB |
| 3 Long run | Hardly noticeable on SD. | Cable length 50 m, Noise (SNR) 55 dB |
| 4 Very long | A little softer: a long studio run; faint grain. | Cable length 100 m, Noise (SNR) 50 dB |
| 5 Poor | Softer, fine grain in flat areas. | Cable length 150 m, Noise (SNR) 45 dB |
| 6 Bad | Soft with tails, grainy. | Cable length 220 m, Noise (SNR) 40 dB |
| 7 Ruined | Smeared, with tails; grainy. | Cable length 300 m, Noise (SNR) 35 dB |

**Bandwidth** (`bandwidth`): How much horizontal detail the link keeps, on every channel: the standard's full band down to a fifth of it, on SD and HD alike.

| Level | What you see | Settings |
|---|---|---|
| 0 Full | As it comes. | Link bandwidth as it comes |
| 1 Fine | Fine detail just softened. | Link bandwidth 85 % |
| 2 Slightly soft | Slightly soft fine detail. | Link bandwidth 70 % |
| 3 Soft | Soft: small text and fine detail blurred. | Link bandwidth 60 % |
| 4 Softer | Soft outlines; colour edges a little smeared. | Link bandwidth 50 % |
| 5 VCR-like | Like a VCR's playback: soft outlines, little fine detail, smeared colour. | Link bandwidth 40 % |
| 6 Blurry | Blurry outlines, the colour bleeding past them. | Link bandwidth 30 % |
| 7 Very blurry | Very soft: only large shapes stay sharp. | Link bandwidth 20 % |

### Presets

| Preset | What it recreates |
|---|---|
| 100 m of RG-59 (`long_cable`) | A long run of ordinary coax: the high frequencies roll off, so fine detail and edges soften. |


<a id="convert-adc"></a>

## ADC (`convert.adc`)

Analog to digital: samples an [ANALOG-VIDEO] signal into Y'CbCr 4:4:4 frames at 13.5 MHz, 4fsc or a custom clock, with an anti-alias filter, back-porch clamp, AGC and 8- or 10-bit quantisation. RF is received and composite and S-Video decoded first, with the receiver's and decoder's settings. Audio wired in with the video is converted to PCM as an Audio ADC would, with the Audio settings.

### System (`decoder_system`)

The colour system the decoder is set to. Auto follows the signal; another system on the same line count misreads it, as a TV, VCR or capture card switched to the wrong standard did (NTSC on a PAL-M set: no colour; PAL-60 on an NTSC-4.43 set: line-alternating hue). Another line count is refused.

**Looks like:** No colour, colour rolling through the picture, or hue that alternates from line to line, on a signal that is fine on another set.

**Cause:** A set, VCR or capture card switched to the wrong colour standard: it looks for its own subcarrier, burst and V switch in a signal that has another's.

*default auto · options: Auto (the signal's own); NTSC-M (7.5 IRE setup); NTSC-J (no setup); PAL-B/G/D/K/I; PAL-M; PAL-N; PAL-60 (PAL at 4.43 MHz on 525 lines); NTSC-4.43 (NTSC at 4.43 MHz on 525 lines); NTSC-50 (NTSC at 3.58 MHz on 625 lines); SECAM-B/G/D/K/L (625 lines); B/W, 525 lines (RS-170, 7.5 IRE setup): no subcarrier, no burst; B/W, 625 lines: no subcarrier, no burst*

### Colour killer (`killer`)

Turn colour off when the burst (on SECAM, the subcarrier on the back porch) falls below this level (0: never).

**Looks like:** The picture goes black and white when the colour burst is too weak, instead of showing wrong or noisy colour.

**Cause:** A decoder's colour killer, which every colour set had: a weak burst means a B/W programme or a signal too poor to decode.

*default 20 % · typical 5–30 % · 0 %: never*

| Value | What you see |
|---|---|
| 0 % | never: weak colour boosted, noisy |
| 10 % | a tolerant set |
| 20 % | an ordinary set |
| 40 % | a strict set: colour drops on a weak burst |

### Colour killer noise (`killer_noise`)

Turn colour off when the burst's SNR falls below this, in dB, as real decoders did for weak, snowy signals: the receiver's AGC keeps the burst's level, but noise buries it (0: never). 10 dB drops colour below about 30 dBµV of RF. NTSC and PAL only.

**Looks like:** On a weak, snowy signal the picture goes black and white instead of showing blotchy colour noise.

**Cause:** A decoder's killer judging the burst's noise: the receiver's AGC keeps the burst's level up while snow buries it.

*default 10 dB · typical 5–20 dB · 0 dB: never*

| Value | What you see |
|---|---|
| 0 dB | never: colour noise down to the weakest signal |
| 6 dB | colour hangs on deep into the snow |
| 10 dB | an ordinary set: colour off below about 30 dBµV |
| 20 dB | colour off as soon as snow shows |

![Colour killer noise at 20 dB](impairments/convert-adc-killer_noise.jpg)
*Colour killer noise at 20 dB.*

### Noise figure (`noise_figure_db`)

RF input: the tuner's noise figure, which with the signal strength sets the snow.

**Looks like:** More snow on a weak signal, as if it were weaker by the same dB; on a strong one, no change.

**Cause:** The tuner's own noise: a good one adds little, an old valve set or a cheap tuner more, a masthead amplifier makes the system's figure low.

*default 6 dB · typical 3–12 dB*

| Value | What you see |
|---|---|
| 3 dB | a good tuner, or a masthead amplifier |
| 6 dB | an ordinary set |
| 12 dB | an old or cheap tuner: visibly more snow |

![Noise figure at 12 dB](impairments/convert-adc-noise_figure_db.jpg)
*Noise figure at 12 dB.*

### Sensitivity (`sensitivity_dbuv`)

RF input: the weakest signal the AGC can still bring up to full level. Below it the AGC runs out of gain: the picture goes dim and flat and the burst shrinks until the colour goes, as well as the snow growing.

**Looks like:** On a signal weaker than this, a dim, flat picture whose colour fades out, besides the snow; a stronger one is unchanged.

**Cause:** How much gain the tuner and IF have for the AGC to add: a good set brings up a weak station to full contrast, an old portable leaves it dim.

*default -20 dBµV · typical 30–55 dBµV · -20 dBµV: no limit*

| Value | What you see |
|---|---|
| 30 dBµV | a good 1990s set |
| 45 dBµV | an ordinary 1970s or 1980s set |
| 55 dBµV | a 1970s portable: fringe stations come up dim |

![Sensitivity at 55 dBµV](impairments/convert-adc-sensitivity_dbuv.jpg)
*Sensitivity at 55 dBµV.*

### Sound detector (`sound_detector`)

RF input: how the FM sound is taken off. Intercarrier, from the beat of the vision and sound carriers, buzzes with bright pictures and captions, worse off tune; quasi-split, against the vision carrier filtered and limited, hardly at all. System L's AM sound always has its own channel.

**Looks like:** On the received sound (the audio output): intercarrier buzzes at the field rate with bright pictures and captions, more off tune, and harshly when white over-modulates; quasi-split stays quiet. On a weak signal intercarrier sound breaks up into hiss and clicks first.

**Cause:** How the set took the sound off: most sets used the vision carrier's beat with the sound carrier (intercarrier), which carries the picture's modulation into the sound; later and better sets used a separate quasi-split sound IF.

*default intercarrier · options: Intercarrier (most sets); Quasi-split sound (later sets)*

### Simple mode

Each scale sets a group of the settings above, from 0 (pristine) to 7; `--set NODE.SCALE=LEVEL` on the command line.

**Tuner** (`tuner`): The receiver's tuner, for an RF input: its own noise (more snow on a weak signal) and how far it has drifted off tune, letting the sound carrier in as a fine pattern.

| Level | What you see | Settings |
|---|---|---|
| 0 Good | A good tuner, spot on: the least snow on a weak signal. | Noise figure 3 dB, Fine tuning 0 kHz |
| 1 Ordinary | An ordinary set, tuned right. | Noise figure 6 dB, Fine tuning 0 kHz |
| 2 Slightly off | A little off tune: no visible change. | Noise figure 7 dB, Fine tuning 250 kHz |
| 3 Off tune | Off tune: a faint fine pattern over the picture; a weak signal a little snowier. | Noise figure 8 dB, Fine tuning 350 kHz |
| 4 Drifting | A faint fine pattern you notice on flat areas. | Noise figure 9 dB, Fine tuning 400 kHz |
| 5 Drifted | A fine pattern over the whole picture. | Noise figure 10 dB, Fine tuning 450 kHz |
| 6 Badly drifted | A strong pattern from the sound carrier; a weak signal visibly snowier. | Noise figure 12 dB, Fine tuning 500 kHz |
| 7 Ruined | A heavy pattern across everything, the colour beating; weak signals very snowy. | Noise figure 15 dB, Fine tuning 550 kHz |

### Presets

| Preset | What it recreates |
|---|---|
| 1970s portable (`portable_1970s`) | A small 1970s portable: a noisy tuner with little gain to spare and a diode detector. A weak station comes up dim and flat and loses its colour; a strong neighbour gets through. |
| Ordinary 1980s set (`set_1980s`) | An ordinary 1980s living-room set: a fringe station is snowy and a little dim, the colour going before the picture. |
| Good 1990s set (`good_1990s`) | A good 1990s set with a synchronous detector and stereo sound: a weak station keeps its contrast down to about 30 dBµV and only gets snowier. |


<a id="convert-a2a"></a>

## A2A (`convert.a2a`)

Analog to analog: converts any signal form to any other, as a box would. Component to composite or S-Video encodes; composite to S-Video separates Y/C; composite or S-Video to component decodes (with the decoder's settings); between colour systems on the same lines it decodes and encodes again. RF is received first, as a TV's tuner did (with the receiver's settings); its sound comes out on the audio output.

System, Colour killer, Colour killer noise, Noise figure, Sensitivity, Sound detector: as on [ADC](#convert-adc).

### Simple mode

Each scale sets a group of the settings above, from 0 (pristine) to 7; `--set NODE.SCALE=LEVEL` on the command line.

**Tuner** (`tuner`): The receiver's tuner, for an RF input: its own noise (more snow on a weak signal) and how far it has drifted off tune, letting the sound carrier in as a fine pattern.

| Level | What you see | Settings |
|---|---|---|
| 0 Good | A good tuner, spot on: the least snow on a weak signal. | Noise figure 3 dB, Fine tuning 0 kHz |
| 1 Ordinary | An ordinary set, tuned right. | Noise figure 6 dB, Fine tuning 0 kHz |
| 2 Slightly off | A little off tune: no visible change. | Noise figure 7 dB, Fine tuning 250 kHz |
| 3 Off tune | Off tune: a faint fine pattern over the picture; a weak signal a little snowier. | Noise figure 8 dB, Fine tuning 350 kHz |
| 4 Drifting | A faint fine pattern you notice on flat areas. | Noise figure 9 dB, Fine tuning 400 kHz |
| 5 Drifted | A fine pattern over the whole picture. | Noise figure 10 dB, Fine tuning 450 kHz |
| 6 Badly drifted | A strong pattern from the sound carrier; a weak signal visibly snowier. | Noise figure 12 dB, Fine tuning 500 kHz |
| 7 Ruined | A heavy pattern across everything, the colour beating; weak signals very snowy. | Noise figure 15 dB, Fine tuning 550 kHz |

### Presets

| Preset | What it recreates |
|---|---|
| 1970s portable (`portable_1970s`) | A small 1970s portable: a noisy tuner with little gain to spare and a diode detector. A weak station comes up dim and flat and loses its colour; a strong neighbour gets through. |
| Ordinary 1980s set (`set_1980s`) | An ordinary 1980s living-room set: a fringe station is snowy and a little dim, the colour going before the picture. |
| Good 1990s set (`good_1990s`) | A good 1990s set with a synchronous detector and stereo sound: a weak station keeps its contrast down to about 30 dBµV and only gets snowier. |


<a id="convert-standards_converter"></a>

## Analog Standards Converter (`convert.standards_converter`)

Converts an analog signal between NTSC, PAL and SECAM. On the same lines it transcodes the colour (decode, then encode again) and keeps every field; between 525/59.94 and 625/50 it decodes, converts the fields in a digital field store (drop/repeat, field blend or motion-compensated, or optically: a camera filming a monitor) and encodes on the other standard, with new sync. Composite, S-Video or component out; RF is received first. Audio wired in goes out with the video, re-cut to the new field rate at the same speed.

### Monitor phosphor decay (`phosphor_ms`)

Optical method: the monitor phosphor's decay time constant. The camera stores the light of each line over its own field, so how much it gets depends on when the monitor last refreshed that line; that drifts at the difference of the rates (about 10 Hz) and rolls a dark band through the picture. A longer decay evens it out.

**Looks like:** A dark band rolling slowly through the picture, about ten times a second.

**Cause:** A camera filming a monitor on the other standard: early converters worked this way before field stores.

*default 10 ms*

### Flicker (`flicker`)

Optical method: how much of that beat shows (100%: as the phosphor gives it).

**Looks like:** A dark band rolling slowly through the picture, about ten times a second.

**Cause:** A camera filming a monitor on the other standard: early converters worked this way before field stores.

*default 100 %*

### Tube lag (`lag`)

Optical method: how much of the last field the camera tube keeps, so moving things smear.

**Looks like:** Moving things leave a smear behind them.

**Cause:** A camera filming a monitor on the other standard: early converters worked this way before field stores.

*default 30 %*

| Value | What you see |
|---|---|
| 10 % | a short smear |
| 30 % | moving things trailing |
| 85 % | heavy trails behind all motion |

### Optical bandwidth (`optical_bandwidth`)

Optical method: the softness of the monitor's spot and the lens, as a −3 dB bandwidth across the picture (the same spot size down).

**Looks like:** The whole picture soft, as through a lens slightly out of focus.

**Cause:** A camera filming a monitor on the other standard: early converters worked this way before field stores.

*default 2.5 MHz*

| Value | What you see |
|---|---|
| 1 MHz | blurred |
| 2.5 MHz | soft |
| 4 MHz | sharp for the method |

### Geometry (`geometry`)

Optical method: barrel distortion of the monitor and the lens, how far the corners move in (negative: pincushion). The camera is framed on the monitor's width, so the corners go dark.

**Looks like:** Straight lines bowed: barrel distortion, worst at the edges.

**Cause:** A camera filming a monitor on the other standard: early converters worked this way before field stores.

*default 3 %*

| Value | What you see |
|---|---|
| 0 % | straight |
| 3 % | the edges slightly bowed |
| 10 % | the picture strongly bowed |

System, Colour killer, Colour killer noise, Noise figure, Sensitivity: as on [ADC](#convert-adc).

### Simple mode

Each scale sets a group of the settings above, from 0 (pristine) to 7; `--set NODE.SCALE=LEVEL` on the command line.

**Optical converter** (`optical`): With the optical method, the camera and monitor's condition: the rolling flicker band, the tube's smear, the spot's softness and the bowed geometry.

| Level | What you see | Settings |
|---|---|---|
| 0 Well kept | A faint rolling band, little smear, sharp for the method. | Monitor phosphor decay 20 ms, Flicker 20 %, Tube lag 10 %, Optical bandwidth 4 MHz, Geometry 0 % |
| 1 Good | A light rolling band, a short smear behind motion. | Monitor phosphor decay 15 ms, Flicker 50 %, Tube lag 20 %, Optical bandwidth 3.2 MHz, Geometry 1.5 % |
| 2 Typical | A rolling dark band, soft, moving things trailing. | Monitor phosphor decay 10 ms, Flicker 100 %, Tube lag 30 %, Optical bandwidth 2.5 MHz, Geometry 3 % |
| 3 Tired | A clear band, softer, longer trails; the edges bowed. | Monitor phosphor decay 8 ms, Flicker 100 %, Tube lag 40 %, Optical bandwidth 2.2 MHz, Geometry 4 % |
| 4 Worn | A strong band, soft, trails behind all motion. | Monitor phosphor decay 6 ms, Flicker 100 %, Tube lag 50 %, Optical bandwidth 2 MHz, Geometry 5 % |
| 5 Poor | A deep band, blurry, smeared motion, bowed edges. | Monitor phosphor decay 5 ms, Flicker 100 %, Tube lag 60 %, Optical bandwidth 1.7 MHz, Geometry 6 % |
| 6 Bad | A deep band, very soft, heavy trails, the picture bowed. | Monitor phosphor decay 4 ms, Flicker 100 %, Tube lag 70 %, Optical bandwidth 1.4 MHz, Geometry 8 % |
| 7 Ruined | A dark band rolling through a blurred, smeared, bowed picture. | Monitor phosphor decay 3 ms, Flicker 100 %, Tube lag 85 %, Optical bandwidth 1 MHz, Geometry 10 % |

**Tuner** (`tuner`): The receiver's tuner, for an RF input: its own noise (more snow on a weak signal) and how far it has drifted off tune, letting the sound carrier in as a fine pattern.

| Level | What you see | Settings |
|---|---|---|
| 0 Good | A good tuner, spot on: the least snow on a weak signal. | Noise figure 3 dB, Fine tuning 0 kHz |
| 1 Ordinary | An ordinary set, tuned right. | Noise figure 6 dB, Fine tuning 0 kHz |
| 2 Slightly off | A little off tune: no visible change. | Noise figure 7 dB, Fine tuning 250 kHz |
| 3 Off tune | Off tune: a faint fine pattern over the picture; a weak signal a little snowier. | Noise figure 8 dB, Fine tuning 350 kHz |
| 4 Drifting | A faint fine pattern you notice on flat areas. | Noise figure 9 dB, Fine tuning 400 kHz |
| 5 Drifted | A fine pattern over the whole picture. | Noise figure 10 dB, Fine tuning 450 kHz |
| 6 Badly drifted | A strong pattern from the sound carrier; a weak signal visibly snowier. | Noise figure 12 dB, Fine tuning 500 kHz |
| 7 Ruined | A heavy pattern across everything, the colour beating; weak signals very snowy. | Noise figure 15 dB, Fine tuning 550 kHz |

### Presets

| Preset | What it recreates |
|---|---|
| 1960s optical converter (a camera filming a monitor) (`optical_1960s`) | A camera on one standard filming a monitor on the other, as early transatlantic links did: soft, with a smeared phosphor trail. |
| Early field drop/repeat converter (`drop_repeat`) | The first digital converters: fields dropped or repeated, so motion judders. |
| 1970s electronic field-store converter (`field_store_1970s`) | A 1970s field-store converter: neighbouring fields blended, so motion is smooth but doubled. |
| Late-1990s motion-compensated converter (`motion_compensated_1990s`) | A late-1990s converter that follows motion: smooth and sharp, with the odd artefact on fast action. |


<a id="input-analog_video"></a>

## Analog Video Source (`input.analog_video`)

Reads a video file (anything FFmpeg decodes) as a complete component [ANALOG-VIDEO] signal: YPbPr or RGB with blanking and sync, on 525/625 lines, 240p/288p or HD. Horizontal detail comes from a bandwidth (pure analog) or from a DAC's pixels and dot clock.

### Bandwidth share (`bandwidth_share`)

Every channel's bandwidth as a share of the standard's (the auto figures), so it means the same on SD and HD; 100 %: the standard's. A channel's own bandwidth, where narrower, applies instead.

**Looks like:** The whole picture goes soft: outlines, then everything but large shapes.

**Cause:** A source with little detail to give: a VCR's playback, a cheap camera or converter, a long or poor link.

*default 100 % · 100 %: the standard's*

| Value | What you see |
|---|---|
| 20 % | very soft: only large shapes stay sharp |
| 40 % | like a VCR's playback |
| 60 % | soft: small text blurred |
| 85 % | fine detail just softened |

### Bit depth (`dac_bits`)

Quantises each channel to this many bits (0: ideal).

**Looks like:** Smooth gradients break into flat steps (banding).

**Cause:** The converter in a console, home computer or graphics card: early ones had few bits and no deglitching.

*default 0 · typical 4–10 · 0: ideal*

| Value | What you see |
|---|---|
| 3 | a few flat steps for every gradient |
| 5 | banding in gradients |
| 7 | smooth |

### Level error (`level_error_pct`)

The DAC's output level error: white comes out this much too high (or low).

**Looks like:** The whole picture too bright (whites hot) or too dim.

**Cause:** The converter in a console, home computer or graphics card: early ones had few bits and no deglitching.

*default 0 % · typical -5–5 %*

### Glitch energy (pV·s) (`glitch_pvs`)

The impulse at a code transition where every bit toggles; others scale with the bits that change.

**Looks like:** Fine ticks along gradients, where many bits change at once.

**Cause:** The converter in a console, home computer or graphics card: early ones had few bits and no deglitching.

*default 0*

| Value | What you see |
|---|---|
| 1000 | nothing to see |
| 3000 | faint ticks along gradients |
| 10000 | gradients striped with glitches |

### Simple mode

Each scale sets a group of the settings above, from 0 (pristine) to 7; `--set NODE.SCALE=LEVEL` on the command line.

**Bandwidth** (`bandwidth`): How much horizontal detail the signal keeps: the standard's full band, down to a fifth of it (on SD, 5.5 MHz down to 1.1 MHz).

| Level | What you see | Settings |
|---|---|---|
| 0 Full | The standard's full band: as sharp as it gets. | Bandwidth share the standard's |
| 1 Fine | Fine detail just softened. | Bandwidth share 85 % |
| 2 Slightly soft | Slightly soft fine detail. | Bandwidth share 70 % |
| 3 Soft | Soft: small text and fine detail blurred. | Bandwidth share 60 % |
| 4 Softer | Soft outlines. | Bandwidth share 50 % |
| 5 VCR-like | Like a VCR's playback: soft outlines, little fine detail. | Bandwidth share 40 % |
| 6 Blurry | Blurry outlines. | Bandwidth share 30 % |
| 7 Very blurry | Very soft: only large shapes stay sharp. | Bandwidth share 20 % |

**DAC quality** (`dac`): With the DAC horizontal mode, the converter's own faults: too few bits (banding), a level error (whites too bright) and glitches where codes change (ticks along gradients), from an ideal one to an early home computer's.

| Level | What you see | Settings |
|---|---|---|
| 0 Ideal | No faults. | Bit depth 0, Level error 0 %, Glitch energy (pV·s) 0 |
| 1 Studio | 10 bits: no visible banding. | Bit depth 10, Level error 0 %, Glitch energy (pV·s) 0 |
| 2 Good | 8 bits: smooth. | Bit depth 8, Level error 1 %, Glitch energy (pV·s) 0 |
| 3 Consumer | Smooth; whites a little bright. | Bit depth 7, Level error 2 %, Glitch energy (pV·s) 300 |
| 4 Cheap | Faint banding in the smoothest gradients. | Bit depth 6, Level error 3 %, Glitch energy (pV·s) 1000 |
| 5 Early | Banding in gradients, faint ticks along them; whites too bright. | Bit depth 5, Level error 5 %, Glitch energy (pV·s) 2500 |
| 6 Crude | Clear steps in every gradient, ticks along them. | Bit depth 4, Level error 7 %, Glitch energy (pV·s) 5000 |
| 7 Ruined | A few flat steps for every gradient, striped with glitches; black tinted. | Bit depth 3, Level error 10 %, Glitch energy (pV·s) 10000 |

### Presets

| Preset | What it recreates |
|---|---|
| 525 lines, 59.94i (480i) (`480i`) | The source on this line standard. |
| 625 lines, 50i (576i) (`576i`) | The source on this line standard. |
| 240p (262 lines, 60.05 Hz) (`240p`) | The source on this line standard. |
| 288p (312 lines, 50.08 Hz) (`288p`) | The source on this line standard. |
| 720p 50 (`720p50`) | The source on this line standard. |
| 720p 59.94 (`720p59.94`) | The source on this line standard. |
| 1080i 50 (`1080i50`) | The source on this line standard. |
| 1080i 59.94 (`1080i59.94`) | The source on this line standard. |
| 1080p 23.976 (`1080p23.976`) | The source on this line standard. |
| 1080p 25 (`1080p25`) | The source on this line standard. |
| 1080p 29.97 (`1080p29.97`) | The source on this line standard. |
| 1080p 50 (`1080p50`) | The source on this line standard. |
| 1080p 59.94 (`1080p59.94`) | The source on this line standard. |
| Console 240p: RGB, 320 px DAC (`console_240p`) | A 1980s–90s games console on a 60 Hz TV: 240 progressive lines from a 320-pixel video chip, its RGB output. |
| Console 288p: RGB, 320 px DAC (`console_288p`) | A 1980s–90s games console on a 50 Hz TV: 288 progressive lines from a 320-pixel video chip, its RGB output. |


<a id="convert-dac"></a>

## DAC (`convert.dac`)

Digital to analog: renders [DIGITAL-VIDEO] frames as a complete [ANALOG-VIDEO] signal with blanking and sync, with the Analog Video Source's options (pure analog bandwidth or a DAC's pixels at a dot clock), as YPbPr, RGB, composite or S-Video. Audio wired in with the video goes out as an Audio DAC would put it out, at the Audio alignment, a block per field.

Bandwidth share, Bit depth, Level error, Glitch energy (pV·s): as on [Analog Video Source](#input-analog_video).

### Simple mode

Each scale sets a group of the settings above, from 0 (pristine) to 7; `--set NODE.SCALE=LEVEL` on the command line.

**Bandwidth** (`bandwidth`): How much horizontal detail the signal keeps: the standard's full band, down to a fifth of it (on SD, 5.5 MHz down to 1.1 MHz).

| Level | What you see | Settings |
|---|---|---|
| 0 Full | The standard's full band: as sharp as it gets. | Bandwidth share the standard's |
| 1 Fine | Fine detail just softened. | Bandwidth share 85 % |
| 2 Slightly soft | Slightly soft fine detail. | Bandwidth share 70 % |
| 3 Soft | Soft: small text and fine detail blurred. | Bandwidth share 60 % |
| 4 Softer | Soft outlines. | Bandwidth share 50 % |
| 5 VCR-like | Like a VCR's playback: soft outlines, little fine detail. | Bandwidth share 40 % |
| 6 Blurry | Blurry outlines. | Bandwidth share 30 % |
| 7 Very blurry | Very soft: only large shapes stay sharp. | Bandwidth share 20 % |

**DAC quality** (`dac`): With the DAC horizontal mode, the converter's own faults: too few bits (banding), a level error (whites too bright) and glitches where codes change (ticks along gradients), from an ideal one to an early home computer's.

| Level | What you see | Settings |
|---|---|---|
| 0 Ideal | No faults. | Bit depth 0, Level error 0 %, Glitch energy (pV·s) 0 |
| 1 Studio | 10 bits: no visible banding. | Bit depth 10, Level error 0 %, Glitch energy (pV·s) 0 |
| 2 Good | 8 bits: smooth. | Bit depth 8, Level error 1 %, Glitch energy (pV·s) 0 |
| 3 Consumer | Smooth; whites a little bright. | Bit depth 7, Level error 2 %, Glitch energy (pV·s) 300 |
| 4 Cheap | Faint banding in the smoothest gradients. | Bit depth 6, Level error 3 %, Glitch energy (pV·s) 1000 |
| 5 Early | Banding in gradients, faint ticks along them; whites too bright. | Bit depth 5, Level error 5 %, Glitch energy (pV·s) 2500 |
| 6 Crude | Clear steps in every gradient, ticks along them. | Bit depth 4, Level error 7 %, Glitch energy (pV·s) 5000 |
| 7 Ruined | A few flat steps for every gradient, striped with glitches; black tinted. | Bit depth 3, Level error 10 %, Glitch energy (pV·s) 10000 |


<a id="signal-audio_line"></a>

## Audio Line (`signal.audio_line`)

The analog audio cable between two machines: consumer and professional levels and their mismatch, the input clipping, a channel inverted, crosstalk, mono summing, the coupling's and the cable's bandwidth, noise, hum and ground-loop buzz.

### Gain (`gain_db`)

A trim on top of the levels' mismatch: a fader or input gain misset.

**Looks like:** Louder or quieter by as many dB; too loud, it clips at the input's headroom.

**Cause:** An input gain or fader misset, or a level matched by ear.

*default 0 dB · typical -12–12 dB*

| Value | What you see |
|---|---|
| -12 dB | much too quiet: the noise and hum come up when it is turned up |
| -6 dB | noticeably quiet |
| 0 dB | as sent |
| 6 dB | noticeably loud: peaks clip on a tight input |
| 12 dB | much too loud: clips on every peak |

### Headroom (`headroom_db`)

Where the receiving input clips, above line-up (0 dBu); a soft clip. 0: it doesn't.

**Looks like:** Peaks above it flattened: a harsh, crackling distortion on loud passages, continuous when the level is well over.

**Cause:** The receiving input's largest signal: professional inputs take +24 dBu or so, consumer ones a few dB over their nominal −10 dBV.

*default 0 dB · typical 8–24 dB · 0 dB: no clipping*

| Value | What you see |
|---|---|
| 6 dB | clips a little above line-up: loud passages crackle |
| 12 dB | a consumer input: a hot professional feed clips on peaks |
| 18 dB | comfortable: only overload reaches it |
| 24 dB | a professional input: clips only far over |

### Polarity (`polarity`)

A channel inverted, as a balanced lead with pins 2 and 3 swapped at one end. A mono input is inverted by any of them.

**Looks like:** Stereo sounds wide and hollow, the centre gone vague; summed to mono, the centre cancels and only the sides are left, thin.

**Cause:** A balanced lead wired with pins 2 and 3 swapped at one end.

*default normal · options: Normal; Left inverted; Right inverted; Both inverted*

### Crosstalk (`crosstalk_db`)

Separation between the channels at 1 kHz; capacitive, so it worsens 6 dB an octave upwards. Stereo only. 0: none.

**Looks like:** The stereo image narrows; one channel faintly heard in the other, its treble most of all.

**Cause:** Capacitance between the conductors of a shared cable or connector, as in SCART and multicore leads.

*default 0 dB · typical 40–90 dB · 0 dB: none*

| Value | What you see |
|---|---|
| 30 dB | the image clearly narrowed |
| 50 dB | a cheap lead: audible on a hard-panned sound |
| 70 dB | ordinary: hard to hear |
| 90 dB | studio wiring: inaudible |

### Low cut (`low_cut_hz`)

A coupling capacitor or transformer: a first-order high-pass, −3 dB here. 0: none.

**Looks like:** Thinner bass, the lowest notes and the hum's fundamental fainter.

**Cause:** A coupling capacitor too small for the input's impedance, or a small line transformer.

*default 0 Hz · typical 5–50 Hz · 0 Hz: none*

| Value | What you see |
|---|---|
| 5 Hz | inaudible |
| 20 Hz | the deepest bass a little lighter |
| 50 Hz | thin bass |
| 150 Hz | tinny: like a small radio |

### High cut (`high_cut_hz`)

The sending output's impedance into the cable's capacitance: a first-order low-pass, −3 dB here. 0: none.

**Looks like:** Duller treble: cymbals and sibilants softened, then muffled.

**Cause:** A high-impedance output driving a long cable: its capacitance and the output's resistance make a low-pass.

*default 0 Hz · typical 8000–30000 Hz · 0 Hz: none*

| Value | What you see |
|---|---|
| 4000 Hz | muffled, like AM radio |
| 8000 Hz | dull: the air gone |
| 15000 Hz | a little soft at the very top |
| 30000 Hz | inaudible |

### Noise (`snr_db`)

Noise below line-up (0 dBu), unweighted in the 22 Hz–22 kHz band. 0: none.

**Looks like:** A steady hiss under the sound, heard in quiet passages.

**Cause:** The sending output's and the receiving input's own noise, and a level set too low on a long run.

*default 0 dB · typical 60–100 dB · 0 dB: no noise*

| Value | What you see |
|---|---|
| 40 dB | a loud hiss under everything |
| 60 dB | a hiss heard in quiet passages |
| 80 dB | faint, heard only turned up |
| 100 dB | inaudible |

### Hum (`hum_db`)

Hum below line-up (0 dBu), r.m.s., all harmonics together. 0: none.

**Looks like:** A steady low hum at the mains frequency, or with `buzz` a harsh buzz, under everything and loudest in silence.

**Cause:** A ground loop between machines plugged into different sockets, an unbalanced lead near a mains transformer, or a broken screen.

*default 0 dB · typical 50–100 dB · 0 dB: no hum*

| Value | What you see |
|---|---|
| 40 dB | loud: obvious all the time |
| 60 dB | clear in quiet passages |
| 80 dB | faint, heard turned up |
| 100 dB | inaudible |

### Simple mode

Each scale sets a group of the settings above, from 0 (pristine) to 7; `--set NODE.SCALE=LEVEL` on the command line.

**Quality** (`quality`): The line's noise, hum and crosstalk together, from a clean studio tie line to a ruined lead.

| Level | What you see | Settings |
|---|---|---|
| 0 Studio | No noise, hum or crosstalk. | Noise no noise, Hum no hum, Crosstalk none |
| 1 Good | Inaudible noise and hum. | Noise 100 dB, Hum 100 dB, Crosstalk 90 dB |
| 2 Clean | Faint hiss and hum, heard only turned right up. | Noise 90 dB, Hum 90 dB, Crosstalk 80 dB |
| 3 Ordinary | Faint hiss and hum turned up. | Noise 80 dB, Hum 80 dB, Crosstalk 70 dB |
| 4 Worn | Hiss and hum in quiet passages; the image a little narrower. | Noise 70 dB, Hum 70 dB, Crosstalk 60 dB |
| 5 Noisy | A clear hiss and hum in quiet passages. | Noise 60 dB, Hum 60 dB, Crosstalk 50 dB |
| 6 Poor | Hiss and hum under everything; the image narrowed. | Noise 50 dB, Hum 50 dB, Crosstalk 40 dB |
| 7 Ruined | Loud hiss and hum, the channels bleeding into each other. | Noise 40 dB, Hum 40 dB, Crosstalk 30 dB |

### Presets

| Preset | What it recreates |
|---|---|
| Pro into consumer (`pro_into_consumer`) | A +4 dBu output into a −10 dBV input: 11.8 dB too hot, the peaks clipping on the consumer input. |
| Consumer into pro (`consumer_into_pro`) | A −10 dBV output into a +4 dBu input: 11.8 dB quiet, so the noise comes up when it is brought back. |
| Ground loop (`ground_loop`) | Two consumer machines on different sockets joined by an unbalanced lead: a buzz from the mains under everything. |
| SCART into a mono set (`scart_mono`) | Stereo through SCART into a mono set or an RF modulator's input: left and right summed, the top end rolled off. |
| Miswired balanced lead (`miswired_balanced`) | A balanced lead with pins 2 and 3 swapped on the right channel: stereo sounds hollow, and a mono sum loses the centre. |
| Long unbalanced run (`long_unbalanced`) | A high-impedance consumer output driving tens of metres of unbalanced cable: dull treble and a little hum. |

