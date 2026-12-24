import json,socket,secrets,os,subprocess as sp,time,tempfile,shutil
from pathlib import Path
app=Path(__file__).resolve().parent
import sys
test=app/'Wave16'/sys.argv[2]/sys.argv[1]
test.mkdir(parents=True,exist_ok=True)
base=Path(os.environ['APPDATA'])/'Adobe/Common/Motion Graphics Templates'
def record(**fields):
    state.update(fields)
    (test/'result.json').write_text(json.dumps(state,indent=2))
    print(fields,flush=True)
state={}
start=time.monotonic()
record(name=test.name,version=sys.argv[3])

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
            ae=('Gaming Lower Third Right','Wave Thirteen')
            pp=('Basic Title','Morning Light')
            ae2=('Sports Graphic Overlay','Victory')
            pp2=('Angled Coming Up Next','Victory')
            items={'fresh':[(pp[0],sys.argv[4]),(ae[0],sys.argv[4])],'mixed':[ae,pp2,ae2,pp],'pp':[pp2,pp],'ae':[ae,ae2],'heavy':[ae,pp,ae2,pp2,ae,pp,ae2,pp2],'duplicate':[ae,pp,ae,pp]}[test.name]
            exe('file.newSequence',width=3840,height=2160,fps=30,name=test.name)
            tracks=len(exe('sequence.inspect')['video'])
            if tracks<len(items):exe('sequence.addTracks',video=len(items)-tracks,audio=0)
            cards={}
            for name,value in items:
                if name in cards:continue
                source,=[p for p in base.rglob('*.mogrt') if p.stem==name]
                assert not source.stat().st_file_attributes & 0x1000
                card=exe('graphics.template.install',path=str(source))
                assert card['canApply'] and any(v in card['issues'] for v in ['AfterEffectsRender','PremiereRender'])
                cards[name]=card['id']
            offset=(app/'status.log').stat().st_size
            start=time.monotonic()
            clips=[]
            for i,(name,value) in enumerate(items):
                clip=exe('graphics.template.apply',template=cards[name],time=0,track=i)['clip']
                x=next(v for v in exe('graphics.template.controls',clip=clip)['controls'] if v['kind']=='text')
                exe('graphics.template.set',clip=clip,values={x['id']:value})
                clips.append((clip,x['id'],value))
            record(count=len(items),layers=[x[0] for x in items],applySeconds=round(time.monotonic()-start,3))
            def snapshot():
                rows=exe('sequence.inspect')['video']
                paths=[]
                for i,(clip,identity,value) in enumerate(clips):
                    it=rows[i]['items'][0]
                    assert it['clip']==clip
                    fields=exe('metadata.get',item=it['item'])['fields']
                    file=next((v['value'] for v in fields if v['id']=='File Path'),'')
                    path=Path(file or 'pending')
                    paths.append(path.name if path.is_file() and path.suffix.lower()=='.mov' else '')
                return paths,max(rows[i]['items'][0]['durationFrames'] for i in range(len(items)))
            times=[None]*len(items)
            for attempt in range(1800):
                paths,frames=snapshot()
                elapsed=round(time.monotonic()-start,3)
                for i,path in enumerate(paths):
                    if path and times[i] is None:times[i]=elapsed
                if all(paths):break
                if b'Traceback' in (app/'status.log').read_bytes()[offset:]:raise RuntimeError('worker failed')
                time.sleep(.2)
            else:raise TimeoutError
            assert len(set(paths))==len(set(items))
            for clip,identity,value in clips:
                assert next(v['value'] for v in exe('graphics.template.controls',clip=clip)['controls'] if v['id']==identity)==value
            record(links=times,ready=elapsed,frames=frames,movies=paths,events=(app/'status.log').read_bytes()[offset:].decode(errors='replace').splitlines())
            exe('file.saveAs',path=str(test/'Verification.fcproj'))
        finally:
            call('app.quit')
            proc.wait(timeout=15)
    finally:
        if proc.poll() is None:proc.terminate()