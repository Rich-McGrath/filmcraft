import json,socket,secrets,os,subprocess as sp,time,tempfile,shutil
from pathlib import Path
app=Path(__file__).resolve().parent
import sys
import csv
mode,binary=sys.argv[1:3]
root=app/'Wave12'/mode
root.mkdir(exist_ok=True)
with (app/'Wave11/Inventory.csv').open(encoding='utf-8-sig') as file:
    items=[item for item in csv.DictReader(file) if '[AE]' not in item['DirectoryName'] and item['BaseName']!='MGT Title 01']
def record(**fields):
    state.update(fields)
    (test/'result.json').write_text(json.dumps(state,indent=2))
    print(fields,flush=True)
with socket.socket() as sock:
    sock.bind(('127.0.0.1',0))
    addr=sock.getsockname()
token=secrets.token_hex(32)
with (root/'app.log').open('wb') as log:
    proc=sp.Popen([app/binary,'--control',str(addr[1]),'--data-dir',root/'Profile','--no-recover'],env=dict(os.environ,FILMCRAFT_CONTROL_TOKEN=token),stdout=log,stderr=log)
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
        def evaluate():
            def exe(command,**params):return call('engine.execute',command=command,params=params)
            exe('file.newProject',name=test.name,force=True)
            exe('file.newSequence',width=1920,height=1080,fps=30,name=test.name)
            card=exe('graphics.template.install',path=str(source))
            record(installed=True,author=card['authorApp'],issues=card['issues'],canApply=card['canApply'])
            assert any(v['id']==card['id'] for v in exe('graphics.template.list',source='user'))
            record(library=True)
            if not card['canApply']:return
            live='PremiereRender' in card['issues']
            if not live: raise RuntimeError('Premiere worker unavailable. Text recovery excluded.')
            applied=exe('graphics.template.apply',template=card['id'],time=0,track=0)
            record(applied=applied.get('issues'),warnings=applied.get('warnings'))
            c=applied['clip']
            def placed():return exe('sequence.inspect')['video'][0]['items'][0]
            frames=placed()['durationFrames']
            def controls():return exe('graphics.template.controls',clip=c)['controls']
            def media():return Path(next((v['value'] for v in exe('metadata.get',item=placed()['item'])['fields'] if v['id']=='File Path'),None) or 'pending')
            initial_log=(app/'status.log').stat().st_size if (app/'status.log').exists() else 0
            before=media()
            initial=controls()
            record(placed=True,frames=frames,fields=len(initial))
            def rendered(previous):
                for k in range(950):
                    time.sleep(1)
                    m=media()
                    if m!=previous and m.is_file():return m
                    if (app/'status.log').exists() and b'Traceback' in (app/'status.log').read_bytes()[initial_log:]:raise RuntimeError('Provider failed')
                raise TimeoutError('Premiere render did not link')
            def samples(path):
                import hashlib
                pixels=sp.check_output(['ffmpeg','-v','error','-i',path,'-vf','fps=6,scale=320:180,format=rgba','-f','rawvideo','-'],timeout=60)
                if not pixels or not any(pixels[3::4]):raise RuntimeError('Empty rendered output')
                return hashlib.sha256(pixels).hexdigest()
            before=rendered(before)
            original=samples(before)
            record(defaultMovie=before.name,defaultHash=original)
            if test.name=='Basic Title':
                try:
                    exe('graphics.template.thumbnail',template=card['id'],width=960,path=str(test/'reference.png'))
                    exe('playhead.set',seconds=1)
                    exe('file.exportFrame',target='program',path=str(test/'original.png'))
                except Exception as ex:print('frame comparison unavailable',ex)
            chosen=None
            for kind in ['text','color','checkbox','slider']:
                chosen=next((x for x in initial if x['kind']==kind),None)
                if chosen:break
            if chosen:
                x=chosen
                value={'text':'Victory','color':'#12da88','checkbox':not x['value']}.get(x['kind'])
                if x['kind']=='slider':value=(x.get('min') or 0) if x['value']!=(x.get('min') or 0) else (x.get('max') or 1)
                updates={x['id']:value}
                if mode in ('Retest','Multi') and len(initial)>1:
                    for j,field in enumerate(initial):
                        if field['id']!=x['id'] and field['kind']=='text':
                            updates[field['id']]='Studio '+str(j+1)
                exe('graphics.template.set',clip=c,values=updates)
                readback={z['id']:z['value'] for z in controls()}
                assert all(readback[identity]==v for identity,v in updates.items())
                record(edited=x['kind'],testedFields=len(updates),kinds=[v['kind'] for v in initial])
            else:print('No supported field',flush=True)
            if not chosen:raise RuntimeError('No editable control')
            try:
                after=rendered(before)
            except RuntimeError:
                after=before
                reason=(app/'Wave12/last-error.txt')
                record(editFailed=reason.read_text()[:330] if reason.exists() else 'No replacement')
                exe('graphics.template.set',clip=c,values={v['id']:v['value'] for v in initial if v['id'] in updates})
                time.sleep(2.5)

            edited=samples(after)
            record(movie=after.name,editedHash=edited,changed=edited!=original)
            if original==edited:record(visualChange=False)
            if chosen and after!=before:
                readback={z['id']:z['value'] for z in controls()}
                assert all(readback[identity]==v for identity,v in updates.items())
            exe('file.saveAs',path=str(test/'Verification.fcproj'))
            record(saved=True,playbackSource='default' if after==before else 'edited')
            if test.name=='Basic Title' and original!=edited:
                exe('playhead.set',seconds=1)
                time.sleep(1)
                exe('file.exportFrame',target='program',path=str(test/'edited.png'))
            call('engine.execute',command='playhead.set',params=dict(seconds=0))
            time.sleep(.25)
            call('ui.menu.invoke',id='playback.toggle',params=dict(monitor='program'))
            for k in range(int(frames/30*3)+12):
                time.sleep(.34)
                s0=call('ui.inspect')['playback']
                if not s0['playing']: break
            record(shown=s0['shown'],dropped=s0['dropped'],stopped=not s0['playing'])
            if s0['playing']:call('ui.menu.invoke',id='playback.toggle',params=dict(monitor='program'))
        try:
            for item in sorted(items,key=lambda i:(i['BaseName']!='Basic Title',i['BaseName'])):
                test=root/item['BaseName']
                if len(sys.argv)>3 and test.name not in sys.argv[3:]:continue
                if len(sys.argv)==3 and (test/'result.json').exists():continue
                test.mkdir(exist_ok=True)
                state={}
                record(name=test.name,version=binary)
                source=Path(item['DirectoryName'])/(test.name+'.mogrt')
                try:
                    assert not source.stat().st_file_attributes & 0x1000
                    evaluate()
                except Exception as ex:
                    record(error=str(ex)[:300])
                    if (app/'Wave12/last-error.txt').exists():record(panelMessage=(app/'Wave12/last-error.txt').read_text()[:330])
        finally:
            call('app.quit')
            proc.wait(timeout=15)
    finally:
        if proc.poll() is None:proc.terminate()