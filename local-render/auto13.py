import json,socket,secrets,os,subprocess as sp,time,tempfile,shutil
from pathlib import Path
app=Path(__file__).resolve().parent
import sys
test=app/'Wave13'/sys.argv[2]/sys.argv[1]
test.mkdir(parents=True,exist_ok=True)
base=Path(os.environ['APPDATA'])/'Adobe/Common/Motion Graphics Templates'
source,=[p for p in base.rglob('*.mogrt') if p.stem==test.name]
assert not (source.stat().st_file_attributes & 0x1000)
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
            exe('file.newSequence',width=1920,height=1080,fps=30,name=test.name)
            card=exe('graphics.template.install',path=str(source))
            record(installed=True,author=card['authorApp'],issues=card['issues'],canApply=card['canApply'])
            assert any(v['id']==card['id'] for v in exe('graphics.template.list',source='user'))
            record(library=True)
            if not card['canApply']:sys.exit(2)
            live=any(x in card['issues'] for x in ['AfterEffectsRender','PremiereRender'])
            assert live
            c=exe('graphics.template.apply',template=card['id'],time=0,track=0)['clip']
            def placed():return exe('sequence.inspect')['video'][0]['items'][0]
            frames=placed()['durationFrames']
            def controls():return exe('graphics.template.controls',clip=c)['controls']
            def media():return Path(next((v['value'] for v in exe('metadata.get',item=placed()['item'])['fields'] if v['id']=='File Path'),None) or 'pending')
            initial_log=(app/'status.log').stat().st_size if (app/'status.log').exists() else 0
            before=media()
            initial=controls()
            record(placed=True,frames=frames,fields=len(initial))
            chosen=None
            for kind in ['text','color','checkbox','slider']:
                chosen=next((x for x in initial if x['kind']==kind),None)
                if chosen:break
            if chosen:
                x=chosen
                value={'text':sys.argv[4],'color':'#12da88','checkbox':not x['value']}.get(x['kind'])
                if x['kind']=='slider':value=(x.get('min') or 0) if x['value']!=(x.get('min') or 0) else (x.get('max') or 1)
                exe('graphics.template.set',clip=c,values={x['id']:value})
                assert next(z['value'] for z in controls() if z['id']==x['id'])==value
                record(edited=x['kind'],newText=value if x['kind']=='text' else None)
            else:print('No supported field',flush=True)
            for k in range(1200 if live else 0):
                time.sleep(1)
                if media()!=before and media().exists():break
                if (app/'status.log').exists() and b'Traceback' in (app/'status.log').read_bytes()[initial_log:]:raise RuntimeError("Render error. See status.log")
                if k in (10,60,150,220):print('Waiting on V1',k,call('ui.inspect').get('status'),flush=True)
                if k==20 and (not (app/'status.log').exists() or (app/'status.log').stat().st_size<=initial_log):raise RuntimeError('Provider never invoked')
            if live:
                assert media()!=before and media().exists()
                record(movie=media().name,elapsed=round(time.monotonic()-start,1))
                lines=(app/'status.log').read_bytes()[initial_log:].decode(errors='replace').splitlines()
                record(events=[s for s in lines if any(v in s for v in ('connected after launch','Reused active','launch requested','After Effects rendering','Opening private','Ready ','Preparing alpha'))])
                exe('playhead.set',seconds=1)
                time.sleep(.7)
                exe('file.exportFrame',target='program',path=str(test/'frame.png'))
            if chosen:assert next(z['value'] for z in controls() if z['id']==x['id'])==value
            exe('file.saveAs',path=str(test/'Verification.fcproj'))
            record(saved=True)
            call('engine.execute',command='playhead.set',params=dict(seconds=0))
            time.sleep(.25)
            call('ui.menu.invoke',id='playback.toggle',params=dict(monitor='program'))
            for k in range(int(frames/30)+3):
                time.sleep(1)
                s0=call('ui.inspect')['playback']
                if not s0['playing']: break
            record(shown=s0['shown'],dropped=s0['dropped'],stopped=not s0['playing'])
            if s0['playing']:call('ui.menu.invoke',id='playback.toggle',params=dict(monitor='program'))
        finally:
            call('app.quit')
            proc.wait(timeout=15)
    finally:
        if proc.poll() is None:proc.terminate()