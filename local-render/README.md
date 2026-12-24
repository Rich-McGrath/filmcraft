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

## Evidence

Only original T2 and Style11 examples were used for format development. The temporary text writer uses the single-run string pointer and length, record size and binary object reference length observed in these examples. The bundled titles were private compatibility inputs only. Panel APIs are documented in Adobe's public [Premiere UXP reference](https://developer.adobe.com/premiere/uxp/).

The previous Wave 12 build passed 60 edited playbacks with 8,709 frames shown, zero dropped, and 101 text fields read back after reopening. Multiple fields were tested together. This does not establish pixel equality to an independent reference. The local reports, including per-title results and project links, remain in the runtime Wave12 folder.

Run the simulated panel tests with node Wave12/test-panel.cjs. The Python checks check12.py, check12png.py and test_temporary.py use the private original fixtures in a sibling outputs directory. Other scripts capture the specific desktop verification workflow, requiring its private inventory and profiles. Keep that workflow separate from a live editing session.
