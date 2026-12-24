"""Full-resolution validation on private saved Wave 16 timelines.
Arguments: case, result group, local binary, background edit text or idle, passes, segment repetitions.
"""
import ctypes,json,socket,secrets,os,subprocess as sp,time,sys
from pathlib import Path
app=Path(__file__).resolve().parent
assert Path(sys.argv[3]).name==sys.argv[3] and 1<=int(sys.argv[5])<=5
test=app/'Wave18'/sys.argv[2]/sys.argv[1]
if (test.parent/'stop-next-case').exists():sys.exit('Stopped before next case at operator request')
test.mkdir(parents=True,exist_ok=True)
def record(**fields):
    state.update(fields)
    (test/'result.json').write_text(json.dumps(state,indent=2))
    print(fields,flush=True)
state={}
record(name=test.name,version=sys.argv[3])

def times():
    vals=[ctypes.c_ulonglong() for _ in range(3)]
    assert ctypes.windll.kernel32.GetSystemTimes(*(ctypes.byref(x) for x in vals))
    return vals[0].value,vals[1].value+vals[2].value
def load(a,b):
    return round(100*(1-(b[0]-a[0])/(b[1]-a[1])),1)

with socket.socket() as sock:
    sock.bind(('127.0.0.1',0))
    addr=sock.getsockname()
token=secrets.token_hex(32)
with (test/'app.log').open('wb') as log:
    proc=sp.Popen([app/sys.argv[3],'--control',str(addr[1]),'--data-dir',test.parent/'Profile','--no-recover'],env=dict(os.environ,FILMCRAFT_CONTROL_TOKEN=token),stdout=log,stderr=log)
    try:
        for _ in range(100):
            assert proc.poll() is None
            try:s=socket.create_connection(addr,timeout=2);break
            except OSError:time.sleep(.12)
        s.settimeout(100)
        f=s.makefile('rb')
        def call(method,**params):
            s.sendall((json.dumps(dict(id=1,method=method,params=params))+'\n').encode())
            r=json.loads(f.readline())
            assert r['ok'],(method,r.get('error'))
            return r['result']
        call('auth',token=token)
        time.sleep(.85)
        try:
            def exe(command,**params):return call('engine.execute',command=command,params=params)

            folder=app/'Wave16'/'Projects'/test.name
            expected=json.loads((folder/'result.json').read_text())
            exe('file.open',path=str(folder/'Verification.fcproj'),force=True)
            call('ui.set',playbackRes='Full')
            time.sleep(1.7)
            rows=exe('sequence.inspect')['video']
            for i,name in enumerate(expected['movies']):
                it=rows[i]['items'][0]
                fs=exe('metadata.get',item=it['item'])['fields']
                path=Path(next(x['value'] for x in fs if x['id']=='File Path'))
                assert path.is_file() and path.name==name

            repeat=int(sys.argv[6])
            assert 2<=repeat<=20
            segment=expected['frames']
            frames=segment*repeat
            tracks=len(expected['movies'])
            originals=[r['items'][0]['clip'] for r in rows[:tracks]]
            exe('timeline.select',clips=originals)
            assert exe('edit.copy')['copied']==tracks
            for i in range(1,repeat):
                exe('playhead.set',seconds=segment*i/30)
                exe('edit.paste')
            rows=exe('sequence.inspect')['video']
            for j,r in enumerate(rows[:tracks]):
                assert len(r['items'])==repeat,[(i,len(x['items'])) for i,x in enumerate(rows)]
                assert all(x['item']==r['items'][0]['item'] for x in r['items'])
                for x in r['items']:
                    assert exe('graphics.template.controls',clip=x['clip'])['controls']
            if test.name=='mixed':
                # Vary two controls after the first cut. Both movies are
                # verified 4K renders from the private edit test.
                prior=app/'Wave16/First-heavy/fresh/result.json'
                targets=json.loads(prior.read_text())['movies']
                for i,track in enumerate((3,0)):
                    clip=rows[track]['items'][1]['clip']
                    control=next(v['id'] for v in exe('graphics.template.controls',clip=clip)['controls'] if v['kind']=='text')
                    exe('graphics.template.set',clip=clip,values={control:'Mountain View'})
                    for _ in range(100):
                        time.sleep(.1)
                        it=exe('sequence.inspect')['video'][track]['items'][1]
                        fields=exe('metadata.get',item=it['item'])['fields']
                        if any(v['id']=='File Path' and Path(v['value']).name==targets[i] for v in fields):break
                    else:raise TimeoutError('edited title did not link')
                record(changedAtFrame=segment)
            record(repeat=repeat,tracks=tracks,segment=segment,clips=tracks*repeat)
            audio=test/'track.wav'
            sp.run(['ffmpeg','-v','error','-y','-stream_loop','-1','-i',app/'Wave16'/'recorder.wav','-t',str(frames/30),'-af','volume=0.12',audio],check=True,creationflags=sp.CREATE_NO_WINDOW)
            item=exe('file.import',paths=[str(audio)])['items'][0]
            exe('timeline.place',item=item,track='A1',seconds=0)
            duration=exe('sequence.inspect')['audio'][0]['items'][0]['durationFrames']
            assert duration==frames,duration
            exe('file.saveAs',path=str(test/'Audio.fcproj'))
            record(layers=expected['layers'],frames=frames,audioFrames=duration)
            runs=[]
            bg=None
            for rep in range(int(sys.argv[5])):
                exe('playhead.set',seconds=0)
                time.sleep(.6)
                if rep==1 and sys.argv[4] not in ('idle','timing'):
                    submitted=time.time()-1
                    offset=(app/'status.log').stat().st_size
                    bg=sp.Popen([sys.executable,'-u',app/'prepare16.py','fresh','Speed-'+sys.argv[2]+'-'+test.name,sys.argv[3],sys.argv[4]],stdout=(test/'background.log').open('wb'),stderr=sp.STDOUT,creationflags=sp.CREATE_NO_WINDOW)
                    for _ in range(600):
                        events=(app/'status.log').read_bytes()[offset:]
                        if b'Waiting for Premiere job-' in events and b'After Effects rendering' in events:break
                        assert bg.poll() is None
                        time.sleep(.15)
                    else:raise TimeoutError('Adobe hosts')
                    job=app/'Wave12'/events.split(b'Waiting for Premiere ')[-1].splitlines()[0].strip().decode()
                    assert job.parent==app/'Wave12' and job.name.startswith('job-')
                    for _ in range(100):
                        if (job/'started.txt').exists():break
                        time.sleep(.04)
                    assert (job/'started.txt').exists()
                    # Give the second Adobe host a few seconds to initialize
                    # while Premiere begins the first frames.
                    time.sleep(3)
                progress=lambda: len(list(job.glob('f?????.png'))) if bg else 0
                # Optional third pass starts during the AE output write.
                # Only sample file size for this session's new temporary movie.
                avi=None
                peak_png=progress()
                peak_avi=0
                if rep==2 and bg:
                    for _ in range(400):
                        files=[f for f in app.glob('render-*/source.avi') if f.stat().st_ctime>=submitted and f.stat().st_size>0]
                        if len(files)==1:
                            avi=files[0]
                            break
                        if b'Preparing alpha movie' in (app/'status.log').read_bytes()[offset:]:break
                        time.sleep(.1)
                size=lambda: avi.stat().st_size if avi and avi.exists() else 0
                start_avi=size()
                start_png=progress()
                events=lambda: (app/'status.log').read_bytes()[offset:].decode(errors='replace').splitlines() if bg else []
                initial=events()
                begin=time.monotonic()
                wall=time.strftime('%H:%M:%S')
                cpu=times()
                call('ui.menu.invoke',id='playback.toggle',params=dict(monitor='program'))
                first=None
                sample=None
                observations=[]
                for k in range(9000):
                    time.sleep(.08)
                    status=call('perf.stats')['playback']
                    elapsed=time.monotonic()-begin
                    if bg and k%4==0:
                        peak_png=max(peak_png,progress())
                        for movie in app.glob('render-*/source.avi'):
                            try:
                                if movie.stat().st_ctime>=submitted:peak_avi=max(peak_avi,movie.stat().st_size)
                            except FileNotFoundError:pass
                    observations.append([round(elapsed,3),status['shown'],status['dropped'],status['audio']['callbacks'],status.get('stackFrames')])
                    if k%40==0:
                        (test/'progress.json').write_text(json.dumps(dict(rep=rep,elapsed=round(elapsed,1),cached=status['stackFrames'],unique=status.get('stackUniqueFrames'),size=status.get('stackDiskBytes'),shown=status['shown'],dropped=status['dropped'])))
                    if not status['playing']:break
                    if first is None and status['shown']>1:first=round(elapsed,3)
                    if sample is None and status['shown']>8:
                        sample=status
                        if sys.argv[4]=="timing":
                            record(first=first,sample=sample)
                            call('ui.menu.invoke',id='playback.toggle',params=dict(monitor='program'))
                            break
                if sys.argv[4]=="timing":
                    assert sample and sample["stackFrames"]==frames
                    break
                usage=load(cpu,times())
                (test/f'samples{rep}.json').write_text(json.dumps(observations))
                runs.append(dict(peak_png=peak_png,peak_avi=peak_avi,shown=status['shown'],dropped=status['dropped'],stopped=not status['playing'],seconds=round(elapsed,3),cpu=usage,first=first,sample=sample,audio=status['audio'],start_png=start_png,end_png=progress(),start_avi=start_avi,end_avi=size(),clock=wall,finish=time.strftime('%H:%M:%S'),before=initial,after=events()))
                record(runs=runs)
                assert not status['playing']
                (test/f'stats{rep}.json').write_text(json.dumps(call('perf.stats'),indent=2))
                assert sample and sample['resolution']=='Full' and sample['shownScale']==1 and not sample['shownDraft'],sample
        finally:
            call('app.quit')
            proc.wait(timeout=15)
        if bg:
            assert bg.wait(timeout=450)==0
            record(events=events())
    finally:
        if proc.poll() is None:proc.terminate()
