# Local FilmCraft render checkpoint

This local-only snapshot pairs the FilmCraft code at 31d9ff42968bd3ada6738bfff1105482dba6cb58 with craft-libs branch mogrt/wave11-reader at c164477e49d636b4f1234f628e0ad60034856562. Keep this checkpoint separate from upstream review branches. The private integrations and test harnesses are local tools.

## Restore the runtime

- Copy this directory into a separate runtime folder, preserving the Wave12 subdirectory. Keep the existing Installed, Movies and Preview directories with saved projects. This source snapshot excludes media, caches, private project files, templates, activation flags, consent data and binaries.
- Use the paired craft-libs checkout and the original local dependency configuration. For a new Windows build set FILMCRAFT_AUTO_HOME to the absolute runtime folder and FILMCRAFT_RENDER_PYTHON to the Python executable before building the filmcraft package. The workers require ffmpeg and ffprobe on PATH. The original test executable was named FilmCraft13.exe.
- The After Effects worker expects the local 2027 executable and a private subtitle-consent.txt in the runtime folder. Keep the existing file for this installation. On a fresh installation an empty file leaves the optional case correction off.
- For Premiere the three files in Wave12/Panel go at the root of a ZIP archive named FilmCraftRender.ccx. Install it with Adobe's installer. The Wave 13 panel version is 1.1.0. Use the original private Wave12/FilmCraftRender.prproj or create an empty 1920 by 1080 square-pixel 30 fps project there with the sequence FilmCraftRender.
- Open the dedicated project and connect the FilmCraft Render panel to the Wave12 folder. Enable the provider with a premiere.ready marker in the runtime folder. Provision the folder through Connect folder once and leave the panel visible when exiting Premiere. FilmCraft restores the project and panel on demand on this installation. Use only trusted inputs. The worker applies single-run text edits to disposable package copies. The originals stay intact.

## Wave 13 automatic startup

The Windows worker uses the fixed Premiere 2027 installation and dedicated Wave12 project only. A new job asks the panel to acknowledge the current folder and active private sequence. If there is no acknowledgment, a launch lock serializes opening the dedicated project. No timeline metadata selects an executable or launch argument. The panel stores the UXP persistent folder token in its private storage. An expired grant or disabled panel can require reconnecting. No tokens or Adobe installations are part of this snapshot.

After Effects continues to use a separate noninteractive process for each fresh render. Both providers validate cached media before deciding to start an Adobe application. The auto13.py harness uses isolated profiles to exercise cold launch, warm reuse and cache hits through FilmCraft. It needs private installed templates and the locally configured build.

## Wave 14 stacked title playback

FilmCraft waits 450 ms after a changed request, then runs at most one job per Adobe host per application instance. A result can only attach to clips that still match its document, sequence, template, provider, canvas and control values. Matching simultaneous clips share the imported movie. Controls remain on their individual timeline clips. During playback, completed links wait for transport to stop.

The session keeps 32 recent request records. It rechecks file sizes and modification times for both master and preview and honors pending Premiere refresh markers. A miss uses the existing disk cache and worker checks. The limit covers memory records only. Rendered files can be referenced by saved projects and are retained.

For the private desktop benchmark, run stack14.py with the case, run group, executable basename, quoted test text and number of passes. Use fresh with new text to exercise both Adobe hosts. Run duplicate with an extra reuse argument after fresh in the same group to check independent edits against known movies. The pp and ae cases each place two titles, mixed places four, and heavy repeats those four on eight tracks. Use a new group for each comparison. Results include a saved timeline, a program frame, times from first placement through observed movie links, playback counters and decoder statistics. Timing includes polling and excludes installation. Close unrelated workloads for meaningful comparisons.

## Wave 15 full-resolution playback

Run stack15.py against private saved Wave14/Final timelines. Supply the case (heavy, mixed, pp or ae), result group, local executable basename, number of load workers and passes. Use zero workers for idle tests. The load option creates short-lived CPU-intensive Python processes, capped at 18 and leaving at least two logical processors free of synthetic workers. Run only on an authorized test machine. Each worker exits after 110 seconds at most and the driver stops its own workers at teardown.

The driver checks movie names, Full resolution, 1.0 scale and draft status. Windows GetSystemTimes measures system-wide busy time during playback. Compare counts with timeline length and elapsed time. A pass should show every frame at normal speed. Monitor counters do not measure physical display scanout. Worker load and sample timing can vary.

## Waves 20–24 private desktop candidate

For the current Premiere panel, deployment checks and upgrade instructions see [PANEL.md](PANEL.md). Use the matching private worker scripts and panel 1.1.1. This development build is tied to the configured Python runtime and local render directory. FilmCraft leaves projects editable while the hosts render. Rapid changes to the same title share a trailing 450 ms deadline. Each host services the oldest eligible change first. Finished masters are checked again before linking after playback. Keep the last linked media until the update succeeds and save after the replacement appears.

### Full-resolution preview

The private Windows build enables FILMCRAFT_STACK_CACHE_MIB=7680 and FILMCRAFT_TITLE_BANK_MIB=7168 at compile time. The second value caps retained decoded pixel data at 7 GiB in system RAM on the test machine. It is an upper bound, not a reservation. Ordinary builds without the second setting skip the layer cache. Long previews use a rolling 16-picture GPU window and a bounded producer. Eligible layers retain a padded, chroma-aligned rectangle containing all nontransparent pixels. The compositor uses clip motion and opacity at each timeline position and can reuse the same source pixels across different placements. Cache entries belong to one document and render revision. Changing media or the project can require a new preparation pass.

The shortcut is intentionally conservative. It is for 3840 × 2160 live media with normal blending, static axis-aligned transforms, frame sampling and ordinary playback speed. Masks, unsupported effects, transitions, captions and other ineligible content use the regular planner. After the pixel budget is exhausted, uncached frames can still use the lossless disk path. The per-preview disk ceiling is 48 GiB. Earlier disk or device errors fall back to ordinary playback. The cache is temporary. No preview data is distributed.

### Private acceptance

With the local Wave 16 recording and approved sources available, run stack24.py with case, new group, executable basename, distinct edit text, 2 and the section count. Use pp with 18 sections and ae and mixed with 12 each. The installed sources remain private. The driver checks install and library visibility, full-resolution rendered links, controls on each clip before and after playback, a second-section text change, continuous audio and application frame counters. It launches background edit bursts during replay. Review both cut exports and the background frame alongside telemetry. Keep test profiles, source files, renders, project files and output reports outside Git.

In perf.stats, stackFrames counts addressable positions. stackLayerFrames counts planned positions backed by decoded layers. They still require GPU composition. stackLayerBytes counts retained source pixel bytes, excluding other allocations. stackDiskBytes measures preview scratch data only, excluding source movies and Adobe output. The host jobs have separate startup costs. Cold playback timing starts at Play once the full-size title movies are linked.

## Wave 19 progressive UHD playback

Start playback in Full at 1× with overlapping live titles. Long disk-backed previews can start before the whole range is ready. The writer publishes a contiguous prefix only after each frame has been written. A rolling reader can consume that prefix while composition continues. The first frame uses the monitor compositor. For later pictures the worker requests a separate device on the same adapter and falls back to the monitor device if unavailable.

The startup estimate discounts observed throughput and budgets at most 1.65 remaining unique pictures per second of buffered playback, leaving three seconds of reserve. This can still mean a long wait on mostly unique footage. The worker slows down after late refreshes. The stackMaxCatchUpFrames statistic records the largest buffered recovery in a preview. The transport retains the audio clock, holds new requests during recovery and presents already prepared pictures in order with up to 170 ms of lag. The 250 ms timer applies only while lag exceeds 100 ms. At 30 fps this allows five frames. This can produce uneven frame spacing even if the meter records no skipped pictures. The stackFrames statistic now reports committed timeline positions, while stackUniqueFrames counts submitted pictures including pending writes.

For private desktop validation, stack19.py accepts the Wave 18 arguments. Use one pass, a fresh group and new text for each job. Run pp first with 15 sections and ae with 9, then prepare16.py mixed Projects19 with the matching executable and a placeholder text argument and run mixed with 10 sections. The mixed case uses the same group's pp background edit for section two. Refresh the private source projects with prepare16.py when the renderer cache key changes. The driver varies scale and opacity across sections, verifies live title controls and requests fresh Premiere and After Effects jobs when playback starts. The overlap rows contain elapsed seconds, shown frames, committed positions, peak Premiere PNG count and peak temporary After Effects movie bytes. Retain only code in version control.

During private rendering the headless After Effects child runs below normal priority. On hosts with at least eight logical processors available, its Windows affinity is limited to half the allowed processors up to eight. This applies only to the process spawned for this job. FilmCraft's FFmpeg master encodes use below-normal priority and limited decoder, filter and encoder threads. Background edits can take longer to become available. The After Effects cache key includes render.py so a helper change can require regeneration.

## Wave 18 preview preparation

The disk path now packs 256-byte blocks and merges adjacent uniform blocks with the same RGBA value. A bounded worker compresses and writes while later frames compose. For repeated live titles, the index compares enabled layers in order at their clip-local times. Only the clip identity and timeline start are normalized. The same source and settings on the same track can reuse the first stored picture. Other footage, unsupported effects, transitions or captions disable this shortcut. The stackUniqueFrames counter counts stored pictures and stackFrames counts covered timeline frames. A new project revision can require fresh preparation.

Use stack18.py with the Wave 17 arguments below. For startup measurement use timing as the background text and one pass. For full runs use new background text and two passes. The 60-second pp case uses 12 sections. The 64-second ae, mixed and heavy cases use eight each. Keep all private media, local projects and test output outside version control.

## Wave 17 long UHD previews

Use Full resolution at 1× and press Play where two or more live titles overlap. The desktop build retains the Wave 16 GPU cache for short ranges. When the remaining range exceeds its budget, FilmCraft prepares the same full-size composite into an automatically removed temporary file. It stores each 512-byte block verbatim or as one repeated RGBA pixel. Playback reads ahead into a 16-frame GPU window, with a small bounded transfer queue. Changing the project or render revision discards the preview. The worker restarts at the requested frame on replay or a seek outside the window.

First play prepares the remaining range before audio starts. The time and scratch space grow with the duration and complexity of the composite. At 3840 × 2160, high-detail video can require about 1 GB per second of timeline. Leave space on the Windows temporary volume. The playback counter stackDiskBytes measures actual scratch data. An available SSD, sufficient room and sustained upload bandwidth matter. The frame limit no longer decides whether longer previews run.

For local verification run stack17.py with a Wave 16 case name, group, executable basename, unique background text, pass count 2 and number of segments. It uses the private prerequisite recordings and titles from Wave 16. The mixed case changes two controls on the second segment using the known Mountain View renders. Pass one includes preview preparation. Pass two runs while a separate local session requests new titles from both hosts. The driver records frame counts, audio callbacks and changes in the private output file sizes.

## Wave 16 UHD playback

The private Windows build sets FILMCRAFT_STACK_CACHE_MIB to 7680 at compile time. Omit the variable to disable this optional feature on other machines. Budget for full RGBA8 output surfaces in addition to the application's working textures and the Adobe processes. One 3840 × 2160 output uses 33,177,600 bytes. This build can hold up to 242 frames, about eight seconds at 30 fps. The cap is per FilmCraft instance.

With GPU compositing, select Full playback resolution and press Play at 1× where at least two live templates overlap. If the remaining timeline fits, the monitor prepares a full-size GPU composite for each frame before starting transport and audio. Watch the preparation count in the status bar. Playback starts from the prepared textures, retaining the real audio clock. An edit that advances the render revision invalidates the preview. The cache expires after 60 seconds of stopped inactivity on the next UI pass. Longer ranges, alternate resolutions and export use the ordinary path. Movie files on disk and title controls remain independent.

The private harness needs prepare16.py and stack16.py alongside the configured workers, existing authorized installed titles and the engine multicam test recording in Wave16/recorder.wav. No project, audio or title asset is included. Prepare heavy, mixed, pp and ae under Projects. The playback script takes case, result group, local executable name, unique background text and pass count 2. It trims and attenuates the audio test fixture, links it to A1, saves a local project and requests Full resolution. The first pass builds the cache. The second launches fresh edits from a separate FilmCraft session and waits for both Adobe workers before starting playback. Use idle for a control. The optional pp relink mode reuses the original First-heavy run with Mountain View.

The test records program frame counters, number of cached frames, actual signal callbacks, missing audio frames, audio clock selection, elapsed time and Adobe worker timestamps. Counts measure software presentation and audio-buffer delivery. Physical display and speaker output are outside the instrumentation.

## Evidence

Only original T2 and Style11 examples were used for format development. The temporary text writer uses the single-run string pointer and length, record size and binary object reference length observed in these examples. The bundled titles were private compatibility inputs only. Panel APIs are documented in Adobe's public [Premiere UXP reference](https://developer.adobe.com/premiere/uxp/).

The previous Wave 12 build passed 60 edited playbacks with 8,709 frames shown, zero dropped, and 101 text fields read back after reopening. Multiple fields were tested together. This does not establish pixel equality to an independent reference. The local reports, including per-title results and project links, remain in the runtime Wave12 folder.

Run the simulated panel tests with node Wave12/test-panel.cjs. The Python checks check12.py, check12png.py and test_temporary.py use the private original fixtures in a sibling outputs directory. Other scripts capture the specific desktop verification workflow, requiring its private inventory and profiles. Keep that workflow separate from a live editing session.
