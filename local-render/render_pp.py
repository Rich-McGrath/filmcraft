"""Private Premiere job producer. Never execute code from a template."""
import json,sys,hashlib,time,shutil,traceback,tempfile,subprocess
from pathlib import Path
from fractions import Fraction
home=Path(__file__).resolve().parent
queue=home/'Wave12'
def log(msg):
    with (home/'status.log').open('a',encoding='utf8') as f:print(time.strftime('%H:%M:%S'),'Premiere',msg,file=f)
def check(ok,reason):
    if not ok:raise ValueError(reason)
def probe(p):
    data=subprocess.check_output(['ffprobe','-v','error','-select_streams','v:0','-show_streams','-of','json',p],timeout=45,creationflags=subprocess.CREATE_NO_WINDOW)
    return json.loads(data)['streams'][0]
def verify(p,w,h,n):
    v=probe(p)
    check(v['width']==w and v['height']==h and Fraction(v['avg_frame_rate'])==30 and int(v['nb_frames'])==n and v['pix_fmt'].startswith(('yuva','gbrap','rgba','argb','bgra')),'Invalid alpha movie or duration')
def launch():
    # Only the operator's private project, never a path from a timeline or package.
    project=queue/'FilmCraftRender.prproj'
    check(project.is_file() and not project.is_symlink(),'Missing private Premiere project')
    exe=r'C:\Program Files\Adobe\Adobe Premiere Pro 2027\Adobe Premiere Pro.exe'
    log('Opening private Premiere session')
    proc=subprocess.Popen([exe,str(project)],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,
                          stderr=subprocess.DEVNULL,creationflags=subprocess.CREATE_NO_WINDOW)
    log('Premiere launch requested PID '+str(proc.pid))
def connect(d):
    # The challenge lives in a fresh per-request directory. Old connection
    # records (and even a live process without the panel) cannot satisfy it.
    challenge=d/'wake.txt'
    challenge.touch(exist_ok=False)
    try:
        _wait_for_panel(d)
    finally:
        # Retire the challenge before cleanup can remove awake.txt.
        # Otherwise a panel poll may recreate it during directory removal.
        challenge.unlink(missing_ok=True)

def _wait_for_panel(d):
    def ready():
        try:return (d/'awake.txt').read_text(encoding='utf-8-sig').startswith('FilmCraft Render 1.')
        except (FileNotFoundError,PermissionError):return False
    for _ in range(10):
        if ready():
            log('Reused active Premiere connection')
            return
        time.sleep(.2)
    import msvcrt
    # Only one cold launch even if two FilmCraft instances submit at once.
    with (queue/'launch.lock').open('a+b') as lock:
        lock.seek(0)
        for _ in range(750):
            if ready():return
            try:msvcrt.locking(lock.fileno(),msvcrt.LK_NBLCK,1)
            except OSError:
                time.sleep(.2)
                continue
            try:
                if not ready():launch()
                for _ in range(600):
                    if ready():
                        log('Premiere connected after launch')
                        return
                    time.sleep(.2)
                break
            finally:
                lock.seek(0)
                msvcrt.locking(lock.fileno(),msvcrt.LK_UNLCK,1)
    raise TimeoutError('Premiere did not acknowledge the private sequence')
def main(req):
    key=req['id']
    check(key.startswith('mogrt:') and len(key)==70 and all(c in '0123456789abcdef' for c in key[6:]),'Invalid ID')
    root=home/'Installed'/key[6:]
    spec=json.loads((root/'panel.json').read_bytes())
    check(spec['id']==key and spec.get('provider')=='premiere','Not a Premiere job')
    w,h=req['width'],req['height']
    n=round(spec['seconds']*30)
    check(1<=n<=18000 and all(type(x)==int and 1<=x<=8192 for x in (w,h)),'Invalid frame geometry')
    controls=[]
    for p,c in zip(spec['controls'],req['controls'],strict=True):
        check(p['id']==c['id'],'Control mismatch')
        value=c['value']
        if p['kind']=='text':check(isinstance(value,str) and len(value)<=16384,'Invalid text')
        controls.append(dict(name=p['name'],kind=p['kind'],initial=p['default'],value=value))
    request=dict(controls=controls,frames=n)
    body=json.dumps(request,allow_nan=False).encode()
    digest=hashlib.sha256(b'premiere-v1'+key.encode()+body+str((w,h)).encode()).hexdigest()
    target=home/'Movies'/(digest+'.mov')
    target.parent.mkdir(exist_ok=True)
    refresh=queue/'Refresh'/digest
    if target.exists() and not refresh.exists():
        verify(target,w,h,n)
        return target
    check(shutil.disk_usage(home).free>max(2_000_000_000,w*h*n*6),'Not enough disk space')
    with tempfile.TemporaryDirectory(prefix='job-',dir=queue) as tmp:
        d=Path(tmp)
        src=d/'title.mogrt'
        shutil.copyfile(root/'title.mogrt',src)
        check(hashlib.sha256(src.read_bytes()).hexdigest()==key[6:],'Package changed')
        if any(c['value']!=c['initial'] for c in controls):
            import runpy
            prepare=runpy.run_path(str(Path(__file__).resolve().with_name('temporary_text.py')))['prepare']
            original=src.read_bytes()
            updated=prepare(original,controls)
            check(updated!=original,'Copy could not apply controls')
            src.write_bytes(updated)
            body=json.dumps(dict(controls=[],frames=n),allow_nan=False).encode()
            log('Rendering private temporary edit')
        connect(d)
        (d/'request.tmp').write_bytes(body)
        (d/'request.tmp').rename(d/'request.json')
        log('Waiting for Premiere '+d.name)
        for i in range(900):
            if (d/'failed.txt').is_file():raise RuntimeError((d/'failed.txt').read_text(encoding='utf8')[:300])
            if (d/'done.txt').is_file():break
            if i>=120 and not (d/'started.txt').exists():raise TimeoutError('Premiere stopped responding')
            time.sleep(1)
        else:raise TimeoutError('Premiere export timed out')
        (d/'request.json').unlink(missing_ok=True)
        source=d/'output.mov'
        sequence=not source.exists()
        inputs=['-i',source]
        if sequence:
            check(len(list(d.glob('f?????.png')))==n,'Missing frames')
            for i in range(n):check((d/f'f{i:05}.png').is_file(),'Frame gap')
            retaken=[]
            for i in range(min(4,n)):
                later=d/f'r{i:05}.png'
                if later.exists():
                    original=d/f'f{i:05}.png'
                    if later.read_bytes()!=original.read_bytes():retaken.append(i)
                    later.replace(original)
            log('Opening frames changed on repeat '+str(retaken))
            inputs=['-framerate','30','-start_number','0','-i',d/'f%05d.png']
        v=probe(d/'f00000.png' if sequence else source)
        check(v['pix_fmt'].startswith(('yuva','gbrap','rgba','argb','bgra')),'Premiere export has no alpha channel')
        if not sequence:check(abs(int(v['nb_frames'])/Fraction(v['avg_frame_rate'])-n/30)<0.08,'Premiere duration mismatch')
        vf=f'fps=30,scale={w}:{h}:force_original_aspect_ratio=decrease:flags=lanczos,format=yuva444p10le,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:color=black@0,tpad=stop_mode=clone:stop_duration=0.1'
        out=d/'master.mov'
        subprocess.run(['ffmpeg','-loglevel','error','-n','-filter_threads','3','-threads','3',*inputs,'-an','-vf',vf,'-frames:v',str(n),'-c:v','prores_ks','-profile:v','4','-threads','4','-alpha_bits','16',out],check=True,timeout=600,creationflags=subprocess.CREATE_NO_WINDOW | subprocess.BELOW_NORMAL_PRIORITY_CLASS)
        verify(out,w,h,n)
        out.replace(target)
        if refresh.exists(): refresh.rename(refresh.with_suffix('.done'))
        log('Ready '+target.name)
        return target
if __name__=='__main__':
    try:print(json.dumps(str(main(json.loads(sys.stdin.buffer.read())))))
    except Exception:
        log(traceback.format_exc())
        sys.exit(1)
