from pathlib import Path
import tempfile,json,threading,subprocess,hashlib,sys,time
sys.path.insert(0,str(Path(__file__).resolve().parent))
import render_pp as pp
with tempfile.TemporaryDirectory() as work:
    pp.home=Path(work)
    pp.queue=pp.home/'Wave12'
    pp.queue.mkdir()
    data=(Path(__file__).resolve().parent.parent/'outputs/Tier1/02-native-graphic.mogrt').read_bytes()
    sha=hashlib.sha256(data).hexdigest()
    key='mogrt:'+sha
    root=pp.home/'Installed'/sha
    root.mkdir(parents=True)
    (root/'title.mogrt').write_bytes(data)
    (root/'panel.json').write_text(json.dumps(dict(provider='premiere',id=key,seconds=.2,controls=[dict(id='x',name='Caption',kind='text',default='Field Notes  /  02')])))
    request=dict(id=key,width=128,height=72,controls=[dict(id='x',value='Test')])
    def mock():
        for _ in range(100):
            for wake in pp.queue.glob('job-*/wake.txt'):
                wake.with_name('awake.txt').write_text('FilmCraft Render 1.1.0')
            p=next(pp.queue.glob('job-*/request.json'),None)
            if p:break
            time.sleep(.1)
        assert json.loads(p.read_bytes())['controls']==[]
        assert (p.parent/'title.mogrt').read_bytes()!=data
        (p.parent/'started.txt').touch()
        subprocess.run(['ffmpeg','-v','error','-f','lavfi','-i','color=red@0.5:size=128x72:rate=30,format=yuva444p10le','-frames:v','6','-c:v','png','-pix_fmt','rgba','-start_number','0',p.parent/'f%05d.png'],check=True)
        (p.parent/'done.txt').touch()
    t=threading.Thread(target=mock)
    t.start()
    out=pp.main(request)
    t.join()
    assert pp.main(request)==out
    (root/'title.mogrt').write_bytes(b'changed')
    request['controls'][0]['value']='Change'
    try:pp.main(request)
    except ValueError as e:assert 'Package changed' in str(e)
    else:raise AssertionError
    print('PASS simulated queue, edit, alpha, duration, cache and integrity checks')
