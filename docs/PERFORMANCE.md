# Performance

## Live Windows comparison and H.264 decode gap, 2026-12-30

These measurements separate live runs against two real Windows 10/11 desktops (local ~19 ms
RTT and long-distance ~191 ms RTT, both using EGFX and reliable RDP-UDP v2 on an Intel Core
Ultra 9 285K Linux X11 client) from an isolated H.264 decoder microbenchmark on the same
machine.

### Live Windows: 0.10.0 vs 0.11.0 and FreeRDP 3.15.0

| Measurement (live Windows) | Baseline | Current |
| --- | ---: | ---: |
| Connect with UDP silently blocked (local ~19 ms RTT) | 4.19 s (`0.10.0`, 4,766 ms first frame) | 0.25 s (`0.11.0`, 2,454 ms first frame) |
| Connect on ~191 ms WAN link (UDP allowed) | 4.22 s (`0.10.0`) | 1.89 s (`0.11.0`) |
| 1080p full-screen animation (~15.5 Mbps, 12 s, local) active busy CPU | 19.6% (peak 25.7%, convert 4.5–7.4%) | 13.0% (peak 16.7%, convert 0.0%) |
| Start menu open, local (~19 ms RTT) | 149.7 ms (`xfreerdp3` AVC444) / 148.3 ms (RFX) | 151.6 ms (UDP) / 148.2 ms (TCP) / 144.0 ms (100 ms hold) |
| Start menu close, local (~19 ms RTT) | 66.1 ms (`xfreerdp3`) | 67.2 ms (`0.11.0`) |
| Start menu open, WAN (~191 ms RTT) | 300.4 ms (`xfreerdp3`) | 221.6 ms (`0.11.0`) |
| Start menu close, WAN (~191 ms RTT) | 245.0 ms (`xfreerdp3`) | 238.2 ms (`0.11.0`) |

Default Windows 10/11 Pro without AVC444 Group Policy negotiated EGFX V10.7 with
`avc420=true avc444=true`, but streamed desktop UI with `ClearCodec` and continuous 1080p
motion with `WireToSurface2` (RemoteFX Progressive). On that real workload, `0.11.0`
reduced active busy CPU by **33.7%** (`busy_total_ms` 2,731 → 2,108 ms). The earlier
`0.8.0` 63 ms Start-menu open gap versus Remmina did not reproduce against `xfreerdp3 3.15.0`.

### Isolated H.264 decode benchmark (Intel Core Ultra 9 285K + Arrow Lake-S VA-API)

To quantify the gap for NVIDIA Linux hosts (where NVIDIA's driver does not implement VA-API
and Win RDP falls back to bundled single-threaded `OpenH264Decoder`), each decoder ran on the
same 120-frame progressive High-profile I+P-only H.264 Annex B clips (`yuv420p`, `bf=0`,
`g=60`, `crf=22`):

| Decoder path | 1080p mean (max fps) | 4K mean (max fps) | Relative to OpenH264 (4K) |
| --- | ---: | ---: | ---: |
| `VaapiH264Decoder::decode_shared` (zero-copy GPU) | 2.08 ms (479.8 fps, med 1.97 ms) | 6.38 ms (156.8 fps, med 6.29 ms) | 5.9× faster |
| `ffmpeg` `libavcodec` CPU, multi-thread (FreeRDP 3 SW path) | 2.49 ms (401 fps) | 5.91 ms (169 fps) | 6.4× faster |
| `ffmpeg` `libavcodec` CPU, single-thread | 5.13 ms (195 fps) | 15.80 ms (63.3 fps) | 2.4× faster |
| `OpenH264Decoder` (Win RDP CPU / NVIDIA fallback) | 10.55 ms (94.8 fps, med 10.67 ms) | 37.69 ms (26.5 fps, med 37.45 ms) | 1.0× |
| `VaapiH264Decoder::decode` (GPU decode + CPU NV12 readback) | 10.46 ms (95.6 fps, med 9.12 ms) | 37.55 ms (26.6 fps, med 33.59 ms) | 1.0× |

These are isolated decoder timings without RDP transport or presentation. They show why
non-VA-API Linux desktops (such as NVIDIA systems exposing `VK_KHR_video_decode_h264` and
`libnvcuvid.so.1`) remain bottlenecked at ~26.5 fps for single-stream 4K AVC420 (~13 fps
for dual-stream 4K AVC444) even on a high-end desktop CPU, and why keeping decoded frames on
the GPU (`decode_shared`) is essential: reading decoded frames back to CPU memory erases the
entire GPU speedup.

## Win RDP 0.8.4 development build, 2026-12-20

In a native Wayland test with a local RDP server, the time to see a newly
rendered desktop after resizing fell by **83%**. The Windows desktops took
**73% less time locally** and **40% less time over the longer link** to
confirm a new size. The local preview covered the gap in 25–31 ms. Those
three measurements end at different events. No single percentage describes
how fast a session feels. Percentages here are reductions in elapsed time,
calculated as `1 − updated / original`.

### Windows from a Wayland session

These are median milliseconds on the two authorized Windows computers. On
each link we ran three pairs with alternating build order after fixing UDP
startup. Each session switched between 1280 × 720 and 1440 × 840 four times.
That gives three startup samples, 24 resize events and 12 enlargements per
build per link. All 12 sessions used reliable RDP-UDP v2, closed cleanly and
completed the 96 requested changes without reconnecting.

| Interval | Local, before → after | Long distance, before → after |
| --- | ---: | ---: |
| Launch to RDP connected | 746 → 265 | 3,635 → 2,282 |
| Launch to visible taskbar | 2,988 → 2,108 | 6,045 → 3,216 |
| Enlargement to first picture in the exposed strip | 463 → 31 | 719 → 25 |
| Resize to display request | 152 → 2.2 | 153 → 1.6 |
| Resize to graphics reset at the requested dimensions | 206 → 56 | 379 → 229 |
| Resize to first observed taskbar change | 401 → 166 | 518 → 336 |
| Resize to last observed taskbar change | 522 → 376 | 622 → 440 |

The client ran under a private headless Sway compositor on an Intel Core i9-13900K.
A graphics reset confirms geometry. The local preview can already be visible
at that point and applications can finish painting later. Taskbar sampling
records variation in small strips of pixels in memory. It cannot measure
when every application becomes interactive. Only window geometry changed
during these runs. No input test ran against the Windows desktops in this
series. Tests that injected keys or generated audio used isolated fixtures.
With three pairs per link, warm caches and server load can move the medians.

The baseline was Win RDP `86278ecc` with IronRDP `7ce37aa5` and logging
instrumentation for missing counters. The comparison used the paced v2
build of [the fork](https://github.com/AKolenda/ironrdp-winrdp/commit/eb6b95e0d6db6ea4eb6e7df16323d56c87272ca5),
based on [upstream `afe191d7`](https://github.com/Devolutions/IronRDP/commit/afe191d7de457ec9766de6ac4097ee431f61ee73).
The Windows runs preceded a change for one spare column on odd-width
windows. Neither tested Windows size uses that path. The compatible
package was exercised again against local servers and GNOME guests.

### UDP startup and recovery

The first three pairs on each link exposed a startup regression. Median
local startup rose from 2,076 to 3,169 ms. On the long-distance link it
fell from 6,162 to 4,575 ms. These earlier builds are kept separately
from the three subsequent pairs above.

In a local diagnostic run the updated client's 1,509-byte TLS ClientHello
spanned two datagrams after the final UDP acknowledgment. The first went out
1.28 ms after the ACK. Both needed retransmission. Two more runs with a
short pause had measured gaps of 10.28 and 10.18 ms and zero retries. The
engine now allows 8 ms from the v2 ACK, counting time the task already
spent waiting. This consumes the existing TLS timeout. Versions 1 and 3 and
established traffic do not pay that delay. These observations on one peer
do not establish a universal timing requirement.

| Transport observation in the last three pairs | Local, before → after | Long distance, before → after |
| --- | ---: | ---: |
| Median smoothed round trip, ms | 34 → 31 | 207 → 206 |
| Retransmitted packets | 3 → 0 | 6 → 2 |
| Duplicate arrivals | 0 → 0 | 153 → 1 |
| Out-of-order arrivals | 0 → 0 | 492 → 509 |
| Receiver window drops | 0 → 0 | 0 → 0 |

The counts are totals across runs. Payload volume differed. Retransmissions,
duplicate arrivals and reordering can occur without physical packet loss.
In particular, these tests do **not** establish a reduction in network loss.

Repeating the [deterministic replay](#packet-delivery) with the current
engine reproduced all 624 results. The two updated endpoints finished
78/78 schedules within 90 simulated seconds with 512 slots, compared to
11/78 for the original endpoints. With the improved receiver held constant,
sender retries fell from 2,596 to 765. For the 24 short reordering schedules,
the updated policy reduced premature retries from 307 to 17 relative to
immediate retry. Each transfer checks delivery order, payload contents
and an empty pending queue. A Windows server controls its own receiver.

### Native Wayland and X11

The loopback fixture sends a distinct color at each resolution, so the
test can distinguish a stretched preview from a new server frame. The
baseline server acknowledges even a repeated layout to allow both clients
to finish on one connection. Each Wayland series includes 25 alternating
pairs and ten more sessions for delayed, ignored, missing or late resize
support and 125%, 150% and 200% scaling.

| Median elapsed time, ms | Initial Wayland series | Compatible package repeat | X11 |
| --- | ---: | ---: | ---: |
| First visible preview | 248.3 → 27.7 | 248.7 → 27.5 | 228.8 → 13.0 |
| First layout request | 151.6 → 1.8 | 151.6 → 1.7 | 151.3 → 13.5 |
| First server pixels at the new size | 267.7 → 61.4 | 268.2 → 46.0 | 228.9 → 44.7 |
| Next server pixels while typing | 248.3 → 56.2 | 253.6 → 51.6 | 229.3 → 40.9 |

Across the two Wayland series all 4,800 key transitions arrived in order.
In the repeat, median key-down delivery during resizing fell from 12.64
to 0.66 ms and the 95th percentile fell from 48.11 to 14.95 ms. Steady
medians were 0.59 and 0.46 ms. The initial series measured 0.50 and
0.58 ms in steady state. The data support a large change during resizing.
They give little evidence of a steady-state change. These times end when
the test server receives the input. The X11 test ran 11 trials of three
builds with 1,320 ordered transitions. The table omits the intermediate build.

When the server ignored a redundant layout, the original Wayland client
needed a second connection and 9.90 s for the first resize in the repeat.
The updated package took 39 ms on one connection. The remaining tests
checked the far corner, pointer mapping, keyboard order and layout count
even when the server kept its original size.

### Continuous dragging and resource use

A separate test compared the session right before the Wayland buffer
change with the updated one. During each four-second drag the compositor
requested 240 sizes and a virtual keyboard sent keys continuously. The
server kept the same image. The client now alternates two buffer pools
during a drag. It releases the spare after 150 ms of inactivity. Seven pairs
per series gave the following medians, except for the key counts.

| Measure | First series | Compatible package repeat |
| --- | ---: | ---: |
| Per-run 95th percentile key delivery, ms | 190.3 → 3.44 | 188.5 → 1.35 |
| Keys taking at least 50 ms | 1,608/2,260 → 0/2,245 | 1,499/2,285 → 0/2,271 |
| Process CPU time in four seconds, ms | 140 → 1,120 | 120 → 560 |
| Peak resident memory, KiB | 42,092 → 55,108 | 40,816 → 56,500 |
| Resident memory after the drag, KiB | 42,092 → 40,944 | 40,816 → 42,088 |
| Layout requests | 8 → 2 | 7 → 2 |

The more responsive path paints more previews. During the drag its CPU
use rose to about 14–28% of one core, with higher peak memory. Two temporary
file descriptors were released after the drag. These values apply to
continuous synthetic resizing. Idle sessions have a different workload.

A separate 30-pair repaint test compared the old cache with a direct copy
when the remote desktop is one pixel narrower than the window. Full
1921 × 1080 repaints took 877 → 480 microseconds, 3841 × 2160 took
8,579 → 4,237 microseconds. The 1920 × 1080 control took 446 → 451.
Full and partial output matched byte for byte. Ten native Wayland sessions
covered 40 odd-width resizes, 160 black padding checks and the last
addressable pointer pixel. See [framebuffer rendering](FRAMEBUFFER-PERFORMANCE.md).

### Graphics and audio

Against upstream `afe191d7`, median process CPU time for the EGFX copy
workload fell from 561 to 270 microseconds at 1080p and from 5,568 to
2,806 at 4K. ZGFX took 7.22 and 7.27 microseconds because the earlier
optimization was already upstream. Progressive decoding on three logical
CPUs took 63.1% less elapsed time than serial decoding across 21 workload
medians, with 2.6% more CPU time (315 pairs). Compared with starting new
workers on demand, reusing workers saved 10.4% elapsed and 5.6% CPU time
(630 pairs). These are isolated decoder timings.

An earlier development build at `89c50ff3` confirmed all 6,004 audio
blocks and delivered 1,800 ordered keyboard events across six simultaneous
playback, capture and graphics tests. The fixture exercised eight endpoints
and separate mono and stereo signals. In ten device-return trials the
median first detected tone arrived 138 ms after the device returned.
Five shutdowns with the devices absent took at most 12 ms. For the Linux
guest and physical-device limitations see [release validation](RELEASE-VALIDATION.md).

The compatible session executable then ran 12 simultaneous tests on
native Wayland. These combined 10 ms playback blocks, a change from
16 kHz mono to 48 kHz stereo capture, keyboard input and changing pixels
every 100, 50 or 32 ms. Six runs also changed the window size 240 times
in four seconds. All 12,008 offered blocks were confirmed, both microphone
formats carried a signal and all 4,800 key transitions arrived in order.
The median per-run 95th percentile key-down delay was 16.28 ms with a
fixed window and 16.40 ms while dragging. No key-down took 50 ms or more.
Confirmation measures protocol delivery. It cannot establish gapless
audio on a physical device.

Two earlier test attempts stopped on a final width check. In a traced
reproduction the compositor accepted a request for 1024 pixels, then
sent 1028 as its last configuration. The client drew 1028. The fixture
now checks the command, compositor bounds, Wayland configuration and
client response separately. All four values matched in the 12 complete
runs and in 45 further short drags on a changing display.

## Win RDP 0.8.4 development build, 2026-12-15

The largest visible gain while dragging a window is local. The session scales
the existing desktop immediately, then asks Windows for the final size. On
the local connection Windows confirmed the new size in about half the time.
On the longer connection the round trip still accounts for most of that wait.

### Two Windows desktops

Each cell shows the median in milliseconds, before → after. Counts are per
build **per desktop**. The two builds were optimized Linux binaries on the
same Intel Core i9-13900K host using X11 in Xvfb and reliable RDP-UDP v2.
The baseline was Win RDP `86278ecc` with IronRDP `7ce37aa5`. The updated
build used the rebased fork at `3024607b`, based on upstream `1b70ae72`.
The [packaged engine](https://github.com/AKolenda/ironrdp-winrdp/commit/4cb5ac2b18e628e79acdf78c6f5cedf49d6ddcb8)
also includes the subsequent upstream changes through
[`72ff6936`](https://github.com/Devolutions/IronRDP/commit/72ff6936edf922fd31044716979a5942de79bede).
The figures below retain the versions that were actually timed.

| From the local event until… | Samples | Local network | Long-distance connection |
| --- | ---: | ---: | ---: |
| Newly exposed area shows a picture on enlargement | 8 | 492 → 22 | 581 → 21 |
| Client issues the display layout request | 16 | 156 → 34 | 155 → 34 |
| Windows confirms a single resize | 16 | 213 → 102 | 391 → 266 |
| Windows confirms the final size after a drag | 6 | 213 → 126 | 386 → 328 |
| Last observed taskbar change after a single resize | 16 | 629 → 465 | 767 → 634 |
| First menu change after releasing the Windows key | 16 | 139 → 142 | 526 → 294 |
| Opening the menu, measured separately | 8 | 203 → 156 | 575 → 313 |
| Closing the menu, measured separately | 8 | 102 → 84 | 493 → 237 |
| First nonuniform taskbar sample after starting the client | 2 | 2,969 → 1,553 | 5,185 → 3,624 |

The confirmation time fell **52% locally and 32% on the longer link**.
The keyboard test improved 44% on the longer link and was essentially
unchanged locally. Startup has just two observations per build and link.
These measurements cannot support a blanket claim about every workload.

- Each build ran twice per desktop, reversing the order on the second pass.
  Each run alternated between 1280 × 720 and 1440 × 840 eight times, and
  opened and closed the Windows Start menu four times. A separate drag
  run used 12 intermediate changes spaced about 15 ms apart before each
  final size. All 88 resizes across both builds received a single matching
  layout confirmation. No resize caused a reconnect.
- The layout timer starts at the final X11 configure request and ends at
  the matching graphics reset. The enlargement timer starts when an
  observer sees the configure event. It measures when a previously empty
  strip shows pixels, which can be a scaled preview. A fresh server paint
  can arrive later. The last taskbar change is followed by 600 ms of local
  quiet and serves as an estimate of settling time.
- The keyboard timer starts on key release and stops on a change in the
  menu area, sampled roughly every 4 ms. Windows rendering and animations
  affect the result. Opening and closing have different latency distributions.
  The combined median pools all 16 events and can move differently from the
  two eight-event medians. No desktop images or typed text are needed for the report.
- A later package with IronRDP `7b68a90a` completed four more resizes and
  eight menu changes per desktop, with no reconnects or receive-window drops.
  These two confirmation runs are separate from the paired comparison.

### Keyboard input under graphics load

This test starts at X11 event injection and stops when a loopback RDP
server handles the key. It includes the window system, client, transport and
server scheduling. It excludes drawing the effect of the keystroke. The server
attempted to send 1024 × 720 bitmap updates on a timer and skipped missed
ticks. The intervals below describe the intended load, not a measured frame rate.

#### Earlier packages at `6d8e05a6`

The Ubuntu 22.04 build and the original client each ran 56 sessions,
reversing their order in the middle two pairs of each block of four.
All 33,600 key events reached the server in order. The first half ran
alongside builds on the same host. The repeat started after those builds
finished. The figures pool both series.

| Requested picture interval | Pairs | Median, ms | 95th percentile, ms | Events over 100 ms | Visible changes/s |
| --- | ---: | ---: | ---: | ---: | ---: |
| Idle | 16 | 1.28 → 1.27 | 2.15 → 2.41 | 0 → 0 | — |
| 50 ms | 16 | 15.01 → 1.59 | 42.36 → 12.19 | 0 → 0 | 20.20 → 20.22 |
| 32 ms | 16 | 17.64 → 1.82 | 35.45 → 21.45 | 20 → 0 | 31.40 → 31.41 |
| 32 ms with grouped input | 8 | 16.37 → 2.66 | 39.74 → 13.96 | 28 → 0 | 31.38 → 31.41 |

Under graphics load the median fell in all 40 pairs and the 95th
percentile fell in 39. With evenly spaced events the pooled median fell
**89% at 50 ms and 90% at 32 ms**. Grouping 15 events at a time reduced
the gain to 84%. The 95th percentile fell 71%, 39% and 65% respectively.
The idle median was almost unchanged and the idle 95th percentile rose
by 0.26 ms. None of these local timings includes the trip to Windows.

<details>
<summary>Repeatability and the Debian 13 build</summary>

| Load | Ubuntu first pass, median ms | Ubuntu repeat, median ms | Debian, median ms | Debian, 95th percentile ms |
| --- | ---: | ---: | ---: | ---: |
| Idle | 1.30 → 1.24 | 1.25 → 1.30 | 1.22 → 1.25 | 2.74 → 1.87 |
| 50 ms | 15.35 → 1.58 | 14.63 → 1.60 | 14.40 → 1.36 | 41.44 → 7.66 |
| 32 ms | 18.07 → 1.72 | 17.02 → 1.93 | 16.64 → 1.65 | 32.22 → 9.71 |
| Grouped | 18.14 → 3.37 | 15.27 → 2.09 | 15.61 → 1.59 | 31.87 → 8.39 |

The Debian 13 comparison delivered all 16,800 events in order. Each
of its 20 pairs under graphics load improved on the median and 95th
percentile. At the 32 ms interval the median rate of visible changes
was 31.34 before and 31.41 after. The two builds ran at different times.
Compare each with its own baseline.

</details>

#### Debian 13 build after the compositor memory change

Two series compared the original with the session executable from the
Debian 13 package at `ed5066a3`. Both used the same test server. The test
reversed the order in the middle two pairs of each block of four. All
33,600 events arrived in order. These are the pooled results.

| Load | Pairs | Median, ms | 95th percentile, ms | Events over 500 ms | Visible changes/s |
| --- | ---: | ---: | ---: | ---: | ---: |
| Idle | 16 | 1.34 → 1.38 | 5.70 → 5.40 | 0 → 0 | — |
| 50 ms | 16 | 18.02 → 1.93 | 51.94 → 30.16 | 0 → 0 | 20.11 → 20.11 |
| 32 ms | 16 | 19.11 → 4.50 | 70.46 → 62.04 | 26 → 25 | 31.43 → 31.33 |
| 32 ms with grouped input | 8 | 23.83 → 7.79 | 137.59 → 76.27 | 51 → 0 | 30.01 → 30.87 |

The median fell **89% at 50 ms and 76% at 32 ms**. It improved in 29 of
32 evenly spaced pairs under load and seven of eight grouped pairs.
The 95th percentile improved less, by 42% and 12% with evenly spaced
keys. At idle, delays above 100 ms rose from two to eleven.

<details>
<summary>Effect of running other work on the same host</summary>

The first series shared the machine with builds and installation checks.
All 16,800 events arrived in order.

| Load | Pairs | Median, ms | 95th percentile, ms | Events over 500 ms | Visible changes/s |
| --- | ---: | ---: | ---: | ---: | ---: |
| Idle | 8 | 1.52 → 1.51 | 8.88 → 9.03 | 0 → 0 | — |
| 50 ms | 8 | 21.50 → 4.82 | 66.47 → 45.49 | 0 → 0 | 19.83 → 19.80 |
| 32 ms | 8 | 21.78 → 13.54 | 150.03 → 89.86 | 26 → 25 | 30.50 → 28.08 |
| 32 ms with grouped input | 4 | 37.33 → 26.24 | 272.59 → 89.46 | 51 → 0 | 26.64 → 27.77 |

With evenly spaced keys the median fell **78% at 50 ms and 38% at 32 ms**.
At the heavier load only five of eight pairs improved. One updated run
accounted for all 25 waits above 500 ms. The original also had one
bad run, in a different pair. The pooled 99th percentile at that load
increased from 506 to 518 ms. The median rate of visible changes fell
8%. Sending 15 key events together reduced the median delay by 30%.

After the builds and installation checks finished, the same test ran again.
Other users still shared the host. All 16,800 events arrived in order.

| Load | Pairs | Median, ms | 95th percentile, ms | Events over 500 ms | Visible changes/s |
| --- | ---: | ---: | ---: | ---: | ---: |
| Idle | 8 | 1.20 → 1.29 | 2.07 → 2.26 | 0 → 0 | — |
| 50 ms | 8 | 15.41 → 1.43 | 42.57 → 10.00 | 0 → 0 | 20.14 → 20.22 |
| 32 ms | 8 | 16.31 → 1.61 | 32.45 → 9.97 | 0 → 0 | 31.48 → 31.43 |
| 32 ms with grouped input | 4 | 15.57 → 2.08 | 36.93 → 11.28 | 0 → 0 | 31.29 → 31.41 |

All 20 pairs under graphics load improved on the median and 95th percentile.
The updated client had no delays above 100 ms. The original had three.
At idle the median was slightly higher in six of eight pairs. The results
vary substantially with activity on the host. Pooling includes both runs
and does not predict a typical user's mix of workloads.

</details>

#### Repeated comparison after the upstream ClearCodec merge

Two series used the same session executable from the Debian packages at
`fb96dfca` and `0c688a98`. The executables were byte-identical. Each pair
ran the original application and the extracted session executable. The
test reversed the order in the middle two pairs of each block of four and
used a monotonic clock in both processes. No client tracing was enabled.
The server received all 33,600 events in order.

The first series shared the host with builds and other tests. The second
ran after those builds ended. Other users of the host could still affect
the results. Combining the two series gives these figures.

| Load | Pairs | Median, ms | 95th percentile, ms | Events over 500 ms | Visible changes/s |
| --- | ---: | ---: | ---: | ---: | ---: |
| Idle | 16 | 1.63 → 1.63 | 6.94 → 6.68 | 0 → 0 | — |
| 50 ms | 16 | 20.75 → 7.38 | 71.81 → 45.67 | 4 → 0 | 19.96 → 20.00 |
| 32 ms | 16 | 35.33 → 13.48 | 273.24 → 65.61 | 122 → 0 | 28.13 → 28.46 |
| 32 ms with grouped input | 8 | 35.77 → 20.82 | 135.95 → 91.01 | 27 → 0 | 28.74 → 28.43 |

All 32 pairs with evenly spaced events under load improved on the median.
The pooled reductions were **64% at 50 ms and 62% at 32 ms**. The median
percentage reductions within each pair were 66% and 64% respectively.
With grouped input the pooled reduction was 42% and seven of eight pairs
improved. The original application had 153 events over 500 ms across all loads.
The updated executable had none. At idle, however, seven events took over
100 ms, up from one.

<details>
<summary>Individual results from the two 56-session series</summary>

First series, with concurrent builds

| Load | Pairs | Median, ms | 95th percentile, ms | Events over 500 ms | Visible changes/s |
| --- | ---: | ---: | ---: | ---: | ---: |
| Idle | 8 | 1.59 → 1.62 | 6.75 → 7.90 | 0 → 0 | — |
| 50 ms | 8 | 22.41 → 10.85 | 97.29 → 54.52 | 4 → 0 | 19.79 → 19.91 |
| 32 ms | 8 | 52.65 → 21.21 | 450.93 → 71.47 | 104 → 0 | 26.43 → 26.11 |
| 32 ms with grouped input | 4 | 45.54 → 30.61 | 237.47 → 104.94 | 27 → 0 | 27.07 → 26.72 |

Under graphics load with evenly spaced keys, the median fell **52% at
50 ms and 60% at 32 ms**. All 16 pairs improved on the median and 14
improved on the 95th percentile. Sending 15 events together reduced both
measures in three of four pairs. With an idle desktop the medians were
nearly equal. The pooled 95th percentile rose 1.15 ms and seven events took
over 100 ms, up from one. This run shared the machine with other work.

The number of visible updates stayed within 2% at each requested load.
There were occasional longer gaps. At 32 ms the median of each run's
longest gap rose from 108 to 112 ms with evenly spaced input. A separate
X11 connection sampled one pixel every 6 ms and could miss intermediate
changes. The tables report the median observed rate across runs.

Second series, after compilation finished

| Load | Pairs | Median, ms | 95th percentile, ms | Events over 500 ms | Visible changes/s |
| --- | ---: | ---: | ---: | ---: | ---: |
| Idle | 8 | 1.68 → 1.64 | 7.40 → 5.99 | 0 → 0 | — |
| 50 ms | 8 | 19.42 → 4.77 | 57.03 → 32.80 | 0 → 0 | 20.14 → 20.06 |
| 32 ms | 8 | 24.69 → 7.44 | 125.31 → 53.53 | 18 → 0 | 30.12 → 29.64 |
| 32 ms with grouped input | 4 | 30.29 → 13.69 | 110.70 → 59.50 | 0 → 0 | 29.63 → 30.12 |

The slower idle 95th percentile did not repeat. With graphics load the
95th percentile fell in 15 of 16 evenly spaced pairs and three of four
grouped pairs.

</details>

#### First package with the eight-turn input limit

This test used the session executable extracted from the Debian package
with IronRDP `86d6a440`. Each pair ran both versions on separate Xvfb
displays, reversing the order in the middle two pairs of each block. Each run
sent 300 key presses or releases, with no tracing. Both processes used the
same monotonic clock. All 16,800 events reached the server in order.

| Load | Pairs | Median, ms | 95th percentile, ms | Events over 500 ms | Visible changes/s |
| --- | ---: | ---: | ---: | ---: | ---: |
| Idle | 8 | 1.53 → 1.47 | 8.87 → 4.41 | 0 → 0 | — |
| 50 ms | 8 | 24.51 → 10.14 | 175.46 → 64.39 | 44 → 5 | 19.61 → 19.34 |
| 32 ms | 8 | 53.30 → 23.65 | 528.50 → 77.52 | 127 → 0 | 25.70 → 25.75 |
| 32 ms with grouped input | 4 | 83.45 → 35.10 | 1,026.40 → 139.22 | 182 → 0 | 24.60 → 24.54 |

With events spaced 13–19 ms apart, the median under graphics load fell
59% at 50 ms and 56% at 32 ms. All 16 loaded pairs improved on that
measure. The 95th percentile improved in 14 of those pairs. Sending
15 events together every 222–258 ms lowered the median and the 95th
percentile in three of four pairs. At idle each build won four pairs on
the median, and one event on the updated build took over 100 ms.

Visible changes/s is the median observed rate across runs. The observer
sampled one pixel of a generated desktop roughly every 6 ms and could miss
updates. Both builds sustained similar rates. These timings measure the
complete application and server on a shared Linux machine. They cannot
predict the latency of a particular Windows desktop.

#### Earlier comparison with the Windows confirmation build

| Requested update interval | Median, ms | 95th percentile, ms | Events over 500 ms |
| --- | ---: | ---: | ---: |
| Idle after the first picture | 1.8 → 1.8 | 8.5 → 8.9 | 0 → 0 |
| 50 ms | 33.0 → 16.2 | 444.0 → 186.4 | 103 → 0 |
| 32 ms | 61.0 → 51.9 | 659.1 → 361.6 | 176 → 21 |

The original build and the package with IronRDP `7b68a90a` each ran eight
passes per load, alternating which build ran first. Each pass issued 300
press or release events 13–19 ms apart. The server received all 14,400
events in order. Half the passes also traced when the client took the event
from its input queue. Timing varied with host load. With tracing off, the
median at a 50 ms interval fell from 38.0 to 21.9 ms. With tracing on it
fell from 27.9 to 12.6 ms. These timings describe the complete test setup
and cannot isolate the effect of any one change to IronRDP.

### Input test with a single turn for queued events

An intermediate package with IronRDP `097ea52a` let queued input run
before another frame decode for one turn. The original build was unchanged.
Four pairs per load ran without client tracing, reversing the order in
the middle two pairs.
The longer follow-up at 32 ms includes those four pairs, plus eight more
without tracing and twelve separate pairs with tracing. All 19,200 events
arrived in order.

| Update interval and sample | Events per build | Median, ms | 95th percentile, ms | Events over 500 ms |
| --- | ---: | ---: | ---: | ---: |
| Idle | 1,200 | 1.63 → 1.60 | 5.30 → 6.06 | 0 → 0 |
| 50 ms | 1,200 | 20.02 → 7.60 | 61.81 → 48.67 | 0 → 0 |
| 32 ms, first four pairs | 1,200 | 27.18 → 26.74 | 219.72 → 377.87 | 0 → 3 |
| 32 ms, all untraced pairs | 3,600 | 22.69 → 9.65 | 116.07 → 149.33 | 0 → 3 |
| 32 ms, all traced pairs | 3,600 | 21.37 → 7.17 | 81.41 → 61.18 | 8 → 0 |

The median was lower in 11 of 12 untraced pairs at 32 ms. The 95th
percentile improved in eight pairs, but the slowest runs raised the
pooled 95th percentile. Under heavy graphics load this build can still
have longer pauses than the original. The traced runs put the median
time from the client taking a key off the queue to the server handling it
at 15.35 → 1.25 ms. Logging changes scheduling, so the traced and
untraced results are reported separately.

### Catching up after a slow frame

The [input scheduler](https://github.com/Devolutions/IronRDP/pull/2764)
lets queued input run for up to eight turns before
making both network reads eligible again. It resumes reads immediately
when the input queue empties. There is no timer or wait to fill a batch.
Control messages, audio and shutdown stay eligible throughout.

The 32 ms test above was repeated with a separate X11 connection sampling
one pixel of the generated image every 6 ms. The first series tried all
six orders of the three binaries twice. The eight-turn candidate differed
from the one-turn binary only in the scheduling limit. A second series
compared the two limits directly. A third sent 15 transitions together
every 222–258 ms to exercise a backlog. All 22,800 events arrived in order.

| Series | Build | Events | Median, ms | 95th percentile, ms | Over 100 ms | Visible changes/s |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| First | Original | 3,600 | 44.38 | 456.46 | 735 | 28.16 |
| First | One turn | 3,600 | 20.98 | 304.79 | 522 | 26.47 |
| First | Eight turns | 3,600 | 16.49 | 60.23 | 30 | 28.91 |
| Repeat | One turn | 3,600 | 22.38 | 172.30 | 423 | 28.04 |
| Repeat | Eight turns | 3,600 | 18.84 | 63.51 | 12 | 28.45 |
| Grouped | One turn | 2,400 | 26.04 | 639.23 | 420 | 26.96 |
| Grouped | Eight turns | 2,400 | 28.41 | 93.34 | 83 | 27.31 |

Eight turns reduced the 95th percentile in 19 of 24 evenly spaced pairs
and five of eight grouped pairs. The grouped median increased by 2.37 ms.
The longest gaps between visible updates sometimes increased too. For
example, the median of each run's maximum gap in the initial series was
122 ms with one turn and 135 ms with eight. Visible changes/s is the median
of per-run observations during input. The sampler can miss a change between
polls. The server, display and both builds shared a busy machine, so compare
within a series and expect results to vary with scheduling.

### Isolating the one-turn scheduling change in IronRDP

An independent test compared upstream `1b70ae72` with just the input
scheduling change. When input is already queued, the session loop defers
new TCP and UDP reads for one turn. The following turn admits reads again.
This limits how many ready graphics messages can run ahead of input.

The timer started just before a synthetic key event entered the client
queue and stopped when the session loop took it. These times exclude X11,
transport to the server and screen updates. The loopback TCP server checked
all 40,000 presses and releases in order. Both optimized Linux binaries used
the same timing probes. They alternated which ran first in each pair.

| Requested update interval | Events per build | Median, ms | 95th percentile, ms | Events over 100 ms |
| --- | ---: | ---: | ---: | ---: |
| Idle | 2,000 | 0.13 → 0.14 | 0.21 → 0.24 | 0 → 0 |
| 50 ms | 6,000 | 0.15 → 0.15 | 12.30 → 13.49 | 10 → 4 |
| 32 ms | 6,000 | 0.17 → 0.16 | 37.79 → 21.14 | 157 → 26 |
| 16 ms | 6,000 | 0.85 → 2.70 | 36.79 → 30.91 | 135 → 76 |

Each run sent 500 events at 13–19 ms intervals without waiting for the
previous event to be consumed. The longest observed sequence of TCP reads
ahead of queued input fell from 14 to one. Total delays over 100 ms fell
from 302 to 106. Results varied across pairs, including slower individual
runs. At the heaviest load the median increased and the client received
4,442 image updates versus 4,783. The server skipped missed ticks, so the
number of available frames also depended on host scheduling.

### Repeating the isolated test with a bounded burst

The same loopback test compared three schedulers in all six possible
orders. It sent 500 events per run at each requested graphics interval.
The server received all 18,000 events in order. No producer had to retry
a full queue. These tests time only the interval between sending a local
event to the engine and the engine taking it off the queue.

| Interval | Scheduler | Median, ms | 95th percentile, ms | 99th percentile, ms | Over 100 ms | Images |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 32 ms | Upstream | 0.141 | 12.606 | 31.309 | 3 | 1,697 |
| 32 ms | One turn | 0.153 | 23.466 | 65.279 | 7 | 1,670 |
| 32 ms | Eight turns | 0.143 | 12.558 | 27.463 | 3 | 1,702 |
| 16 ms | Upstream | 0.230 | 24.907 | 81.412 | 21 | 2,485 |
| 16 ms | One turn | 1.693 | 22.593 | 47.617 | 6 | 2,364 |
| 16 ms | Eight turns | 0.179 | 13.680 | 22.558 | 1 | 2,578 |

Under the heavier load, allowing up to eight turns reduced the pooled
95th percentile by 45% compared with upstream. Four of six comparisons
improved on that measure. At 32 ms, the difference was under 0.05 ms
and three of six comparisons improved. The longest observed sequence of
transport reads overtaking a queued event was nine upstream, one with
the first change and zero with the longer burst. Either transport can
still win when input arrives after the loop has already begun waiting.

### Input with two runtime workers

Win RDP uses two Tokio workers for a desktop. A separate loopback test
kept the client session on a local task and switched the runtime to two
workers. It used the same queue probes, a different CPU allocation and
four or eight pairs at each interval. The order reversed for the middle
two pairs of each block of four. All 24,000 transitions reached the server
in order without retries for a full queue.

| Interval | Pairs | Median, ms | 95th percentile, ms | 99th percentile, ms | Images received | Pairs with lower 95th percentile |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Idle | 4 | 0.122 → 0.108 | 0.195 → 0.227 | 3.433 → 4.313 | 4 → 4 | 2 |
| 50 ms | 4 | 0.129 → 0.127 | 9.100 → 8.055 | 20.730 → 31.779 | 743 → 736 | 2 |
| 32 ms | 8 | 0.134 → 0.136 | 24.867 → 14.502 | 119.865 → 35.221 | 2,184 → 2,149 | 5 |
| 16 ms | 8 | 1.471 → 0.143 | 194.678 → 12.454 | 590.512 → 29.680 | 2,612 → 3,012 | 8 |

Each row compares upstream with the eight-turn limit. The largest change
was at 16 ms, where 343 waits over 100 ms fell to 10. The lighter loads
had mixed results, including a higher 99th percentile at 50 ms. These
counts include the initial image and the time the session spent starting
and closing. The server skipped missed timer ticks. Compare the versions
within each row. Other work running on the host varied between tests.

### Typing during sound playback and microphone capture

In each session a loopback server generated pulsed audio while updating the picture. The
client sent the sound from a private virtual speaker back as microphone
input. The server changed the wire format from 16 kHz mono to 48 kHz
stereo while keys were arriving. The client kept the 1,920-byte capture
payload established when the server opened the device. This exercises
[microphone conversion](https://github.com/Devolutions/IronRDP/pull/2763)
and the playback and input queues together.

The packages at `6d8e05a6` each ran twice at three picture intervals.
The server received all 300 key transitions in order in every session,
detected the generated signal in both microphone formats and received a
confirmation for each block it sent. These counts exclude a separate
desktop test with audio but no typing.

| Build | Ordered keys | Playback sent and confirmed | Expired at server before sending | Mono packets | Stereo packets | Key delivery p95 across runs |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Ubuntu 22.04 | 1,800 | 5,809 | 141 | 342 | 4,182 | 7.33–34.58 ms |
| Debian 13 | 1,800 | 5,995 | 3 | 330 | 4,198 | 7.46–9.27 ms |

The heaviest load requested a picture every 32 ms. The Ubuntu build
showed 31.09 and 31.12 changes per second in those two sessions. In the
second, the server discarded 114 blocks before transmission. The Debian
build showed 31.22 and 31.32 changes per second. These runs shared a host
with other work and took place at different times.

The [Open message](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpeai/97db7244-249b-4a79-ad50-7e45e2f760a0)
sets the capture packet size. The [format change rule](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpeai/74e22a5c-535c-481b-a99b-ca30cbd40fd2)
requires a successful switch. One limitation remains when that packet
cannot hold a whole number of frames in the new encoding. For example,
six bytes hold three mono 16-bit samples but only one and a half stereo
frames. IronRDP confirms the change and stops capture in that case. The
tested 1,920-byte packets fit both formats.

<details>
<summary>Earlier tests with the two builds at <code>ed5066a3</code></summary>

Six sessions used the Debian 13 executable.

| Requested picture interval | Playback blocks sent | Confirmed | Expired at server before sending | Ordered key events | Visible changes/s in each run |
| --- | ---: | ---: | ---: | ---: | ---: |
| 100 ms | 1,798 | 1,798 | 32 | 600 | 9.99, 10.14 |
| 50 ms | 1,534 | 1,534 | 206 | 600 | 19.67, 17.35 |
| 32 ms | 1,039 | 1,039 | 726 | 600 | 28.11, 24.63 |

The server received 362 mono and 3,878 stereo microphone packets and
detected the signal in both formats in every session. The client confirmed
all 4,371 dispatched blocks in sequence. The local IronRDP server drops
old audio when more than four blocks accumulate in a batch. An independent
count of those discards explains the other 964 of 5,335 generated blocks.
The heaviest load produced the most discards. A confirmation cannot tell
us whether the sound was smooth or what a listener would hear. These runs
used no physical headset. The Windows hosts did not request capture.

Six more runs used a package built on Ubuntu 22.04 at the same revision.
The server received all 1,800 key events, 348 mono packets and 4,051 stereo
packets. The client confirmed 5,355 of 5,355 transmitted playback blocks.
The server discarded 345 of 5,700 generated blocks before dispatch. The
picture changed 30.15 and 30.82 times per second in the two runs with a
32 ms interval. The packages ran at different times on a shared host, so
the difference in discards cannot be attributed to the distribution.

</details>

### Packet delivery

A deterministic in-memory test connected two IronRDP endpoints and sent
2,048 payloads of 1,140 bytes per transfer. It checked each payload and
delivery order. The 78 cases combine 30 and 180 ms round-trip times,
rates of 1, 4 and 1,024 datagrams per millisecond, and 13 schedules with
delay, periodic loss of data or acknowledgments, or a clean path. Each
case has a 90-second virtual deadline. Completion requires delivery of
all payloads and no packets awaiting acknowledgment at the sender.

| Sender | Receiver | Completed with 64 slots | Completed with 512 slots |
| --- | --- | ---: | ---: |
| Original | Original | 11 / 78 | 11 / 78 |
| Updated | Original | 42 / 78 | 42 / 78 |
| Original | Updated | 78 / 78 | 78 / 78 |
| Updated | Updated | 78 / 78 | 78 / 78 |

The [updated receiver](https://github.com/Devolutions/IronRDP/pull/2759)
can repeat acknowledgments after an ACK goes missing and keep
reordered packets while waiting for the gap. All 312 transfers with an
updated receiver finished with zero receive-window drops. At 512 slots
the original sender needed 2,596 retries with an updated receiver. With
both ends updated, the sender retried 765 packets despite 486 discarded
data packets and 6,271 discarded acknowledgments. The replay discards
every Nth datagram, so the exact number of drops depends on how many
packets the endpoints send.

Across eight updated Windows sessions the client recorded 16
retransmissions and zero receive-window drops. The original client lacked
those counters, and the network can still lose packets. The replay measures
recovery between two versions of IronRDP. It does not predict how a Windows
sender will behave or how frequently users will encounter these conditions.

To isolate the effect of the brief wait after the first gap report, a
separate comparison ran the same 78 cases with the wait set to zero.
Both variants completed all transfers. In the 24 tests with 2–7 ms of
reordering and no intentional loss, immediate gap reports triggered 307
retransmissions. A brief wait reduced that count to 17. The receiver still
reports the first gap immediately and delivers data as soon as it is in order.

### Graphics

Isolated release builds compared individual changes with upstream IronRDP
`1b70ae72`. The upstream ZGFX decoder and compositor sources were identical
at `338eb602`. These are process CPU times. They exclude network latency,
Windows rendering and physical display refresh.

| Operation | Upstream | Updated |
| --- | ---: | ---: |
| Decode five captured Windows ZGFX messages | 238.83 µs | 16.61 µs |
| Commit and copy a 773 × 234 region | 71.23 µs | 40.20 µs |
| Commit and copy a 1920 × 1080 frame | 7.47 ms | 3.56 ms |
| Commit and copy a 3840 × 2160 frame | 30.30 ms | 15.70 ms |

The [ZGFX change](https://github.com/Devolutions/IronRDP/pull/2758) at
`9e748618` ran in 11 alternating pairs of 600 sequences. Each sequence began
with a fresh decoder. The timed region excluded decoder construction and
teardown and included comparing every output byte with its fixture.
The [frame change](https://github.com/Devolutions/IronRDP/pull/2762) at
`0fcd424c` ran in seven alternating pairs after warmup, copying into a
preallocated display buffer. Every pair produced identical pixels.

After a fix for surface ID reuse in `86025afc`, three more sets of seven
pairs each gave speedups of 1.80–2.22× for the small region, 1.87–2.28×
at 1920 × 1080 and 1.88–1.99× at 3840 × 2160. A separate run against the
combined changes in the packaged engine verified the decoded bytes and
display pixels again. These tests measure CPU work inside the client.

Unscaled desktop rows can now be borrowed directly. Earlier frames, scaled
views and regions smaller than their tracking data use copies. With a 100 MiB
cache and a 7680 × 4320 surface, the original second full-frame allocation
exceeded the compositor budget and the test observed no repaint. The updated
path painted all 33,177,600 expected pixels under the same limit.
Desktop and RemoteApp updates reserve space in paint order. A later cache
store or eviction cannot change which copies the client promised to deliver.
After clipping, the compositor gives up storage for discarded regions.
A resize also frees both queues of completed pixel copies and the storage
for old update rectangles. A comparison at `ed5066a3` repeated the pixel
checks and measured 1.92× the original throughput for a complete
1920 × 1080 frame and 1.99× for a 3840 × 2160 frame.

The following run tested all the graphics changes together at `6d8e05a6`.
The graphics code was unchanged from `ed5066a3`. This run shared the host
with builds. All five decoded buffers and every pair of display buffers
matched. The large surface tests again painted every expected pixel.

| CPU time per operation | Upstream `1b70ae72` | Combined fork | Ratio |
| --- | ---: | ---: | ---: |
| Decode five ZGFX messages | 230.24 µs | 11.17 µs | 20.62× |
| Commit and copy a 773 × 234 region | 85.90 µs | 35.53 µs | 2.42× |
| Commit and copy a 1920 × 1080 frame | 17.23 ms | 8.68 ms | 1.99× |
| Commit and copy a 3840 × 2160 frame | 62.39 ms | 30.60 ms | 2.04× |

Different runs can have very different CPU times under contention. Compare
within a row. The decoder handles only part of a frame, so even a large
decoding speedup has a smaller effect on the total time to see an update.

Two other changes affect what those pixels contain. The
[ClearCodec fix](https://github.com/Devolutions/IronRDP/pull/2760) keeps
cache positions in sync even when a column extends outside the desktop.
The [planar decoder](https://github.com/Devolutions/IronRDP/pull/2761)
writes RGBA pixels directly into the destination.

## Historical comparison with Remmina

Win RDP 0.8.0, measured on 2026-09-27 on a desktop with an AMD Ryzen 7 5800X, 64 GB of
RAM and Zorin OS 18.1 (GNOME).

### On a real Windows PC

A Windows 11 PC on the same local network. Win RDP and Remmina were run one after the
other with the same window drag.

| | Win RDP 0.8.0 | Remmina 1.4.43 |
|---|---|---|
| Resize larger: Windows switches to the new size after you let go | 0.20 s | 0.49 s |
| Resize smaller: Windows switches to the new size after you let go | 0.21 s | 0.55 s |
| Resize larger: window fully redrawn | 0.75 s | 1.13 s |
| Press Escape: Start menu starts closing | 84 ms | 92 ms |
| Press the Windows key: Start menu starts opening | 252 ms | 189 ms |

Win RDP resizes about 2.5 times faster. Remmina appears to wait about half a second after
you stop dragging before it asks Windows to resize. Win RDP's larger resize took 0.20 s in
two runs and 0.35 s in one.

Keypresses are close. Win RDP closes the Start menu slightly sooner, and Remmina opens it
about 60 ms sooner. Windows opens the menu when the key is released, so Win RDP may be
sending key releases late; that is not yet explained.

Win RDP connected and signed in within 0.36 s and showed the desktop within 2.4 s.
Remmina's connection time was not measured.

### Memory and CPU compared with Remmina

Both clients connected to the same local test server with a 1920×1080 desktop. The server
draws random patterns, so this compares the clients, not a real Windows desktop.

| | Win RDP 0.8.0 | Remmina 1.4.43 (FreeRDP 3.31) |
|---|---|---|
| Small screen changes, about 60 a second: CPU | 2.9% | 5.4% |
| Small screen changes: memory | 54 MiB | 151 MiB |
| Large screen changes, about 10 a second: CPU | 13.5% | 13.8% |
| Large screen changes: memory | 57 MiB | 167 MiB |

With small changes Win RDP uses about half the CPU; with large changes the two use about
the same. Win RDP uses about a third of the memory in both cases. How Win RDP redraws only
the changed parts of the screen is in
[FRAMEBUFFER-PERFORMANCE.md](FRAMEBUFFER-PERFORMANCE.md).

### The launcher

- Idle after 12 hours open: 0.1% CPU, 19 MiB of memory.
- The window appears about 0.2 s after starting.
- The package is a 13 MB download and about 60 MB installed. It does not need FFmpeg, Qt
  or FreeRDP.

### How these were measured

- CPU is the share of one CPU core, averaged over 20 seconds starting 10 seconds after
  connecting. Each figure is a single run.
- Memory is the resident memory reported by Linux, which counts shared system libraries
  in full, as most tools show it. Counting shared libraries proportionally narrows the
  Remmina comparison to 41 against 64 MiB (small changes) and 45 against 78 MiB (large).
- Win RDP ran in a 1920×1080 window and Remmina full screen without scaling, both on the
  same separate X11 display. The test server is IronRDP's example server; the command is in
  [FRAMEBUFFER-PERFORMANCE.md](FRAMEBUFFER-PERFORMANCE.md).
- On the Windows PC both clients ran in the same nested Wayland compositor, which adds a
  little delay to both. Win RDP connected over UDP; Remmina over TCP, with dynamic
  resolution and the graphics pipeline on. Resize times run from letting go of the window
  edge to each client's log reporting the new size; "fully redrawn" is when the screen
  stopped changing, from screenshots every 10 ms. Key times are to the first changed pixel
  in part of the Start menu, the median of 5 presses.
- Frame rates over UDP and TCP on a Windows host are in the
  [README](../README.md#measured-on-a-clean-lan).
