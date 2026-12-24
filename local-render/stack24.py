"""Private Wave 24 validation. Never add this workspace to the product.
Usage: stack24.py {pp,ae,mixed} GROUP FilmCraft24.exe "Unique edit text" 2 REPEATS
Use 18 repeats for pp, 12 for ae or mixed. Each group/case is single-use.
A second FilmCraft profile exercises rapid text changes during warm playback.
Review background/program.png for both final strings before asserting visual fidelity.
"""
import ctypes
import datetime as dt
import json
import os
import re
import secrets
import socket
import subprocess as sp
import sys
import time
from contextlib import contextmanager
from pathlib import Path

APP = Path(__file__).resolve().parent
PP = 'Basic Title'
AE = 'Gaming Lower Third Right'
P2 = 'Angled Coming Up Next'
A2 = 'Sports Graphic Overlay'
CASES = {'pp': [P2, PP], 'ae': [AE, A2], 'mixed': [AE, P2, A2, PP]}
TEXT = {PP: 'Morning Light', AE: 'Wave Thirteen', A2: 'Victory', P2: 'Victory'}
SECOND = {PP: 'Second Take', AE: 'Wide Angle'}
DURATION = {PP: 148, AE: 240, A2: 240, P2: 150}
STATUS = APP / 'status.log'
NOW = time.monotonic
START = NOW()


def stamp():
    return dt.datetime.now(dt.timezone.utc).isoformat(timespec='milliseconds')


def check(ok, message):
    if not ok:
        raise RuntimeError(str(message))


def cpu_times():
    values = [ctypes.c_ulonglong() for _ in range(3)]
    check(ctypes.windll.kernel32.GetSystemTimes(*(ctypes.byref(v) for v in values)), 'CPU clock unavailable')
    return values[0].value, values[1].value + values[2].value


def record(**values):
    state.update(values, updated=stamp(), elapsed=round(NOW()-START, 3))
    file = folder / 'result.json'
    file.write_text(json.dumps(state, indent=2), encoding='utf-8')
    print(json.dumps(values), flush=True)


def offset():
    return STATUS.stat().st_size if STATUS.exists() else 0


def events(start):
    if not STATUS.exists():
        return []
    with STATUS.open('rb') as stream:
        stream.seek(start)
        return stream.read().decode(errors='replace').splitlines()


@contextmanager
def filmcraft():
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        addr = sock.getsockname()
    secret = secrets.token_hex(32)
    with (folder/'app.log').open('wb') as log:
        proc = sp.Popen([APP/binary, '--control', str(addr[1]), '--data-dir', folder/'Profile',
                         '--no-recover'], env=dict(os.environ, FILMCRAFT_CONTROL_TOKEN=secret),
                        stdout=log, stderr=log)
        try:
            for _ in range(100):
                check(proc.poll() is None, 'Test app exited during launch')
                try:
                    client = socket.create_connection(addr, timeout=2)
                    break
                except OSError:
                    time.sleep(.12)
            else:
                raise TimeoutError('Private app connection')
            with client, client.makefile('rb') as stream:
                client.settimeout(120)

                def call(method, **params):
                    client.sendall((json.dumps(dict(id=1, method=method, params=params))+'\n').encode())
                    result = json.loads(stream.readline())
                    check(result['ok'], (method, result.get('error')))
                    return result['result']

                def exe(command, **params):
                    return call('engine.execute', command=command, params=params)

                call('auth', token=secret)
                time.sleep(.85)
                try:
                    yield call, exe
                finally:
                    try:
                        call('app.quit')
                        proc.wait(timeout=20)
                    except (OSError, ValueError, sp.TimeoutExpired, RuntimeError) as err:
                        record(cleanupError=str(err))
        finally:
            if proc.poll() is None:
                proc.terminate()  # Only the child started above, never an Adobe process.
                proc.wait(timeout=15)
                record(forcedTestAppExit=True)


def control(exe, clip):
    controls = exe('graphics.template.controls', clip=clip)['controls']
    field = next((v for v in controls if v['kind'] == 'text'), None)
    check(field is not None, ('Missing editable text', clip))
    return field, sorted(v['kind'] for v in controls)


def edit(exe, clip, text):
    field, _ = control(exe, clip)
    check(field['value'] != text, ('No-op edit', clip))
    exe('graphics.template.set', clip=clip, values={field['id']: text})
    check(control(exe, clip)[0]['value'] == text, ('Text readback failed', clip))


def movie(exe, item):
    fields = exe('metadata.get', item=item['item'])['fields']
    value = next((v['value'] for v in fields if v['id'] == 'File Path'), '')
    path = Path(value or 'pending')
    return path if path.suffix.lower() == '.mov' and path.is_file() else None


def verify_movie(path, name):
    args = ['ffprobe', '-v', 'error', '-select_streams', 'v:0', '-show_entries',
            'stream=width,height,nb_frames,avg_frame_rate', '-of', 'json', path]
    info = json.loads(sp.check_output(args, creationflags=sp.CREATE_NO_WINDOW))['streams'][0]
    check((info['width'], info['height'], info['avg_frame_rate'], int(info['nb_frames'])) ==
          (3840, 2160, '30/1', DURATION[name]), (name, info))
    return dict(file=path.name, **info)


def wait_links(exe, expected, timeout=900):
    # A movie from a previous text value must not count as the new render.
    start = NOW()
    stable = None
    while NOW() - start < timeout:
        rows = exe('sequence.inspect')['video']
        linked = []
        for track, index, clip, value, old in expected:
            item = rows[track]['items'][index]
            check(item['clip'] == clip, 'Clip identity changed')
            path = movie(exe, item)
            if not path or path == old:
                break
            linked.append(path)
        if len(linked) == len(expected):
            if stable is None or linked != stable[0]:
                stable = linked, NOW()
            elif NOW()-stable[1] >= 1.0:
                for _, _, clip, value, _ in expected:
                    check(control(exe, clip)[0]['value'] == value, 'Lost edited text')
                return linked
        else:
            stable = None
        time.sleep(.35)
    raise TimeoutError('Movie did not link to edited clip')


def install(exe, names, burst):
    base = Path(os.environ['APPDATA'])/'Adobe/Common/Motion Graphics Templates'
    cards = {}
    exe('file.newSequence', width=3840, height=2160, fps=30, name=case)
    missing = len(names) - len(exe('sequence.inspect')['video'])
    if missing > 0:
        exe('sequence.addTracks', video=missing, audio=0)
    for name in names:
        source, = [p for p in base.rglob('*.mogrt') if p.stem == name]
        check(source.resolve().is_relative_to(base.resolve()) and
              not source.stat().st_file_attributes & 0x1000, 'Template is not local')
        card = exe('graphics.template.install', path=str(source))
        author = 'ppro' if name in (PP, P2) else 'aefx'
        check(card['canApply'] and card['authorApp'] == author, ('Cannot apply', name))
        check(any(c['id'] == card['id'] for c in exe('graphics.template.list', source='user')),
              ('Not visible', name))
        cards[name] = card['id']
    record(installedAndListed=names)
    links, edits = [], []
    for track, name in enumerate(names):
        clip = exe('graphics.template.apply', template=cards[name], time=0, track=track)['clip']
        item = exe('sequence.inspect')['video'][track]['items'][0]
        check(item['durationFrames'] == DURATION[name], ('Placement duration', name))
        old = movie(exe, item)
        texts = [new_text+' 1', new_text+' 2', new_text] if burst else [TEXT[name]]
        for value in texts:
            edit(exe, clip, value)
            edits.append(dict(at=stamp(), title=name, value=value))
        links.append((track, 0, clip, texts[-1], old))
    record(editReadbacks=edits, applied=stamp())
    return links


def export_program(exe, name, at):
    exe('playhead.set', seconds=at)
    time.sleep(.6)
    out = folder/name
    exe('file.exportFrame', target='program', path=str(out))
    check(out.is_file() and out.stat().st_size > 100, 'No program image')


def background(exe):
    names = [PP, AE]
    start = offset()
    links = install(exe, names, True)
    outputs = wait_links(exe, links)
    # Verify that each link survives the edit burst and export for human readback.
    details = [verify_movie(p, n) for p, n in zip(outputs, names)]
    export_program(exe, 'program.png', 1.5)
    check(wait_links(exe, links) == outputs, 'Late replacement by earlier edit')
    exe('file.saveAs', path=str(folder/'Background.fcproj'))
    record(movies=details, events=events(start), finished=stamp())


def timeline(exe):
    names = CASES[case]
    segment = max(DURATION[n] for n in names)
    frames = segment * repeats
    check(2700 <= frames <= 3000, 'Expected 90–100 seconds at 30 fps')
    links = install(exe, names, False)
    outputs = wait_links(exe, links)
    record(baseMovies=[verify_movie(p, n) for p, n in zip(outputs, names)])
    exe('timeline.select', clips=[v[2] for v in links])
    check(exe('edit.copy')['copied'] == len(names), 'Copy failed')
    for index in range(1, repeats):
        exe('playhead.set', seconds=segment*index/30)
        exe('edit.paste')
    rows = exe('sequence.inspect')['video']
    modified = []
    for track, title in enumerate(names):
        items = rows[track]['items']
        check(len(items) == repeats, ('Paste failed', track))
        for index, item in enumerate(items):
            check(item['durationFrames'] == DURATION[title], 'Clip length changed')
            clip = item['clip']
            if index == 1 and title in SECOND:
                edit(exe, clip, SECOND[title])
                modified.append((track, index, clip, SECOND[title], outputs[track]))
            if index:
                exe('effects.setParam', clip=clip, effect='motion', param='scale',
                    value=100.0-index*(1.5+track%3))
                exe('effects.setParam', clip=clip, effect='opacity', param='opacity',
                    value=100.0-index*(1+track%2))
    edited = wait_links(exe, modified)
    changed = {m[0]: p for m, p in zip(modified, edited)}
    details = [verify_movie(p, names[t]) for t, p in changed.items()]
    record(cutMovies=details, changedAtFrame=segment, tracks=len(names), clips=len(names)*repeats,
           frames=frames, cutFrames=[segment*i for i in range(1, repeats)])
    audio = folder/'track.wav'
    sp.run(['ffmpeg', '-v', 'error', '-n', '-stream_loop', '-1', '-i', APP/'Wave16'/'recorder.wav',
            '-t', str(frames/30), '-af', 'volume=0.12', audio], check=True, creationflags=sp.CREATE_NO_WINDOW)
    item = exe('file.import', paths=[str(audio)])['items'][0]
    exe('timeline.place', item=item, track='A1', seconds=0)
    check(exe('sequence.inspect')['audio'][0]['items'][0]['durationFrames'] == frames, 'Audio duration')
    exe('file.saveAs', path=str(folder/'Timeline.fcproj'))

    def verify():
        rows = exe('sequence.inspect')['video']
        kinds = {}
        for t, title in enumerate(names):
            check(len(rows[t]['items']) == repeats, 'Lost clip')
            for i, item in enumerate(rows[t]['items']):
                field, types = control(exe, item['clip'])
                kinds[title] = types
                was_edited = i == 1 and t in changed
                value = SECOND[title] if was_edited else TEXT[title]
                path = changed[t] if was_edited else outputs[t]
                check(field['value'] == value and movie(exe, item) == path, ('Stale edit', title, i))
        return kinds

    record(controlKinds=verify(), preparationFinished=stamp())
    return frames, verify


def progress(start, submitted, peaks):
    lines = events(start)
    for line in lines:
        match = re.search(r'Waiting for Premiere (job-[\w-]+)', line)
        if match:
            peaks[0] = max(peaks[0], sum(1 for _ in (APP/'Wave12'/match[1]).glob('f?????.png')))
    for avi in APP.glob('render-*/source.avi'):
        try:
            st = avi.stat()
            if st.st_ctime >= submitted-1:
                peaks[1] = max(peaks[1], st.st_size)
        except FileNotFoundError:
            continue


def playback(call, exe, frames, warm, jobs):
    exe('playhead.set', seconds=0)
    time.sleep(.6)
    label = 'warm' if warm else 'initial'
    src = offset()
    started = stamp()
    begin = NOW()
    baseline = cpu_times()
    first = sample = None
    submitted = None
    previous = -1
    peaks = [0, 0]
    faults = set()
    count = 0
    metrics = ('stackLayerFrames', 'stackLayerBytes', 'stackFrames', 'stackUniqueFrames', 'stackDiskBytes')
    first_stack, last_stack, peak_stack = {}, {}, {}
    coverage = {}
    next_progress = next_scan = 0
    call('ui.menu.invoke', id='playback.toggle', params={'monitor': 'program'})
    with (folder/(label+'.jsonl')).open('w', encoding='utf-8') as stream:
        while True:
            time.sleep(.10)
            status = call('perf.stats')['playback']
            elapsed = round(NOW()-begin, 3)
            check(elapsed <= 1800, 'Playback timeout')
            shown = status['shown']
            # Startup may already have every frame ready on either pass. Do not
            # require a cache transition to start the concurrent render.
            live = {key: status.get(key) for key in metrics}
            for key, value in live.items():
                if isinstance(value, (int, float)):
                    peak_stack[key] = max(value, peak_stack.get(key, value))
            if shown > 1 and first is None and status['playing']:
                first = elapsed
                first_stack = live
                if warm:
                    submitted = time.time()
                    with (folder/'background.log').open('wb') as log:
                        jobs.append(sp.Popen([sys.executable, '-u', str(Path(__file__).resolve()),
                                              *sys.argv[1:], '--background'], stdout=log,
                                             stderr=sp.STDOUT, creationflags=sp.CREATE_NO_WINDOW))
            if status['playing'] and shown > 1:
                count += 1
                last_stack = live
                if not (status['resolution'] == 'Full' and status['shownScale'] == 1 and
                        not status['shownDraft'] and not status['draftDecode'] and status['speed'] == 1):
                    faults.add('Playback was not full resolution and normal speed')
                if not status['audioClock']:
                    faults.add('Audio clock lost')
                if shown < previous:
                    faults.add('Shown frame counter decreased')
                previous = shown
                if shown >= 9 and sample is None:
                    sample = status
            if submitted and elapsed >= next_scan:
                progress(src, submitted, peaks)
                for name, value in zip(('png', 'avi'), peaks):
                    if value > 0 and name not in coverage:
                        coverage[name] = dict(elapsed=elapsed, shown=shown, utc=stamp())
                next_scan = elapsed + .5
            audio = status['audio']
            if audio['missingFrames'] or audio['underruns']:
                faults.add('Audio gap')
            point = dict(utc=stamp(), elapsed=elapsed, shown=shown, dropped=status['dropped'],
                         resolution=status.get('resolution'), scale=status.get('shownScale'),
                         draft=status.get('shownDraft'), audio=audio, peakPNG=peaks[0], peakAVI=peaks[1],
                         stackLayerFrames=live['stackLayerFrames'], stackLayerBytes=live['stackLayerBytes'],
                         **{k:v for k,v in status.items() if k.startswith('stack') and
                            k not in ('stackLayerFrames', 'stackLayerBytes')})
            stream.write(json.dumps(point)+'\n')
            if elapsed >= next_progress:
                stream.flush()
                (folder/'progress.json').write_text(json.dumps(dict(run=label, **point)))
                next_progress = elapsed + 4
            if not status['playing']:
                if first is not None or elapsed >= 3:
                    break
    idle, total = cpu_times()
    cpu = round(100*(1-(idle-baseline[0])/max(1, total-baseline[1])), 1)
    if not sample or first is None or shown != frames or status['dropped']:
        faults.add('Incomplete playback or dropped frames')
    if not audio.get('signalCallbacks') or not audio['callbacks']:
        faults.add('No audio signal')
    if warm and (not all(peaks) or any(v['shown'] >= frames for v in coverage.values())):
        faults.add('No evidence of simultaneous job progress during replay')
    summary = dict(start=started, finish=stamp(), first=first, seconds=elapsed, cpu=cpu, shown=shown,
                   dropped=status['dropped'], stopped=not status['playing'], audio=audio, samples=count,
                   peakPNG=peaks[0], peakAVI=peaks[1], submittedUnix=submitted, issues=sorted(faults),
                   firstStack=first_stack, lastPlayingStack=last_stack, peakStack=peak_stack,
                   renderProgress=coverage)
    (folder/(label+'-stats.json')).write_text(json.dumps(dict(sample=sample, final=status,
        stats=call('perf.stats'), events=events(src)), indent=2))
    record(**{label: summary})
    return faults


def main():
    if is_bg:
        with filmcraft() as (call, exe):
            call('ui.set', playbackRes='Full')
            background(exe)
        return
    jobs = []
    failures = set()
    try:
        with filmcraft() as (call, exe):
            call('ui.set', playbackRes='Full')
            frames, verify = timeline(exe)
            for warm in (False, True):
                failures.update(playback(call, exe, frames, warm, jobs))
            record(postPlaybackControls=verify())
            export_program(exe, 'before-cut.png', 1.5)
            export_program(exe, 'after-cut.png', frames/repeats/30 + 1.5)
    finally:
        for job in jobs:
            code = job.wait(timeout=1050)
            record(backgroundExit=code)
            if code:
                failures.add('Background edit failed')
    if not jobs:
        failures.add('No background edit started')
    if state.get('cleanupError') or state.get('forcedTestAppExit'):
        failures.add('Foreground cleanup required recovery')
    # Keep collecting other cases on measurable playback failures. Never treat exit 0 as pass.
    record(telemetryPass=not failures, issues=sorted(failures), needsVisualReview=True)


if __name__ == '__main__':
    check(len(sys.argv) in (7, 8), __doc__)
    case, group, binary, new_text, passes, raw = sys.argv[1:7]
    is_bg = len(sys.argv) == 8
    check(not is_bg or sys.argv[7] == '--background', 'Invalid mode')
    check(case in CASES and passes == '2' and re.fullmatch(r'[a-zA-Z0-9_-]+', group), __doc__)
    check(re.fullmatch(r'FilmCraft[A-Za-z0-9_-]*\.exe', binary) and (APP/binary).is_file(), 'Missing test build')
    check(new_text.strip() and new_text not in TEXT.values(), 'Use fresh edit text')
    repeats = int(raw)
    folder = APP/'Wave24'/group/case
    if not is_bg and (folder.parent/'stop-next-case').exists():
        sys.exit('Stopped before next case at operator request')
    if is_bg:
        folder = folder/'background'
    folder.mkdir(parents=True, exist_ok=False)
    state = {}
    record(name=case, build=binary, started=stamp(), repeat=repeats, backgroundText=new_text,
           role='edits' if is_bg else 'playback')
    try:
        main()
    except BaseException as e:
        record(error=repr(e), telemetryPass=False)
        raise
