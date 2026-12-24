"""Full-resolution validation on private saved Wave 14 timelines.
Arguments: case, result group, local binary, CPU worker count, passes.
"""
import ctypes,json,socket,secrets,os,subprocess as sp,time,sys
from pathlib import Path
app=Path(__file__).resolve().parent
assert Path(sys.argv[3]).name==sys.argv[3] and 1<=int(sys.argv[5])<=5
test=app/'Wave15'/sys.argv[2]/sys.argv[1]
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
workers=[]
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

            folder=app/'Wave14'/'Final'/test.name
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
            record(layers=expected['layers'],frames=expected['frames'])
            n=int(sys.argv[4])
            assert 0<=n<=min(18,os.cpu_count()-2)
            for _ in range(n):
                workers.append(sp.Popen([sys.executable,'-I','-c','import time;end=time.monotonic()+110\nwhile time.monotonic()<end: sum(range(5000))'],creationflags=sp.CREATE_NO_WINDOW))
            time.sleep(1)
            runs=[]
            for rep in range(int(sys.argv[5])):
                exe('playhead.set',seconds=0)
                time.sleep(.55)
                cpu=times()
                begin=time.monotonic()
                call('ui.menu.invoke',id='playback.toggle',params=dict(monitor='program'))
                first=None
                sample=None
                observations=[]
                for k in range(550):
                    time.sleep(.08)
                    status=call('ui.inspect')['playback']
                    elapsed=time.monotonic()-begin
                    observations.append([round(elapsed,3),status['shown'],status['dropped']])
                    if not status['playing']:break
                    if first is None and status['shown']>1:first=round(elapsed,3)
                    if sample is None and status.get('shown',0)>8:
                        sample=call('perf.stats')['playback']
                usage=load(cpu,times())
                (test/f'samples{rep}.json').write_text(json.dumps(observations))
                assert all(w.poll() is None for w in workers)
                assert sample and sample['resolution']=='Full' and sample['shownScale']==1 and not sample['shownDraft'],sample
                runs.append(dict(shown=status['shown'],dropped=status['dropped'],stopped=not status['playing'],seconds=round(elapsed,3),cpu=usage,first=first,sample=sample))
                record(workers=n,runs=runs)
                assert not status['playing']
                (test/f'stats{rep}.json').write_text(json.dumps(call('perf.stats'),indent=2))
        finally:
            for w in workers:
                if w.poll() is None:w.terminate()
                w.wait(timeout=5)
            call('app.quit')
            proc.wait(timeout=15)
    finally:
        if proc.poll() is None:proc.terminate()
