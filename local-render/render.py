"""Local one-shot render provider. No UI process or watch loop."""
import json,sys,subprocess as sp,hashlib,shutil,time,re,math,tempfile,traceback
from pathlib import Path
from fractions import Fraction
here=Path(__file__).resolve().parent
ae=r'C:\Program Files\Adobe\Adobe After Effects 2027\Support Files\AfterFX.exe'
def log(*a):
    with (here/'status.log').open('a',encoding='utf8') as f: print(time.strftime('%H:%M:%S'),*a,file=f)
def hidden(cmd,timeout=90):
    r=sp.run(cmd,capture_output=True,timeout=timeout,creationflags=sp.CREATE_NO_WINDOW | sp.BELOW_NORMAL_PRIORITY_CLASS)
    if r.returncode:raise RuntimeError(Path(cmd[0]).name+' returned '+str(r.returncode)+' '+r.stderr.decode(errors='replace')[-240:])
    return r.stdout
def probe(p):
    return json.loads(hidden(['ffprobe','-v','error','-select_streams','v:0','-show_streams','-of','json',p]))['streams'][0]
def valid(movie,count):
    v=probe(movie)
    if int(v['nb_frames'])!=count or Fraction(v['avg_frame_rate'])!=30 or v['width']!=w or v['height']!=h or 'a' not in v['pix_fmt']:
        raise ValueError('Invalid rendered movie')
def render_private_ae(script):
    # Only the headless child created here. Leave interactive sessions alone.
    import ctypes
    with sp.Popen([ae,'-m','-noui','-r',str(script)],stdout=sp.DEVNULL,stderr=sp.DEVNULL,
                  creationflags=sp.BELOW_NORMAL_PRIORITY_CLASS) as child:
        try:
            kernel=ctypes.WinDLL('kernel32',use_last_error=True)
            handle=ctypes.c_void_p(int(child._handle))
            mask,system=ctypes.c_size_t(),ctypes.c_size_t()
            if kernel.GetProcessAffinityMask(handle,ctypes.byref(mask),ctypes.byref(system)):
                cpus=[1<<i for i in range(mask.value.bit_length()) if mask.value & (1<<i)]
                if len(cpus)>=8:
                    # Reserve the first logical CPUs for the interactive workload.
                    count=min(8,len(cpus)//2)
                    if kernel.SetProcessAffinityMask(handle,ctypes.c_size_t(sum(cpus[-count:]))):
                        log('Private AE render processor limit',count)
            child.wait(timeout=1200)
        except BaseException:
            child.kill()
            raise
        return child.returncode

def render(job,changes,target):
    if target.exists():
        valid(target,count)
        return target
    if shutil.disk_usage(job).free < max(2*10**9,math.prod(panel["canvas"])*count*5):raise ValueError('Insufficient free space for private render')
    spec=dict(correct=job.name==(here/"subtitle-consent.txt").read_text().strip(),controls=controls,values=changes,seconds=panel['seconds'],project=str(project),hint=panel.get('hint'),name=panel['name'])
    with tempfile.TemporaryDirectory(prefix='render-',dir=here) as tmp:
        d=Path(tmp)
        spec['movie']=str(d/'source.avi')
        script=d/'render.jsx'
        script.write_text((here/'worker.txt').read_text().replace('JOB',json.dumps(spec,ensure_ascii=True)),encoding='utf8')
        log('After Effects rendering',target.stem)
        code=render_private_ae(script)
        movie=d/'source.avi'
        if not movie.exists() or not (d/'ok').exists():raise RuntimeError('Adobe render incomplete, code '+str(code))
        v=probe(movie)
        if abs(int(v['nb_frames'])/Fraction(v['avg_frame_rate'])-count/30)>.05:raise ValueError('Adobe duration mismatch')
        log('Preparing alpha movie',target.stem)
        px=hidden(['ffmpeg','-v','error','-i',movie,'-vf','crop=1:1:0:0','-frames:v','1','-pix_fmt','rgba','-f','rawvideo','-'])
        vf='fps=30,'
        if px in (bytes([0,0,0,0]),bytes([255,255,255,0])):
            inv='negate,' if px[0] else ''
            vf+='format=gbrap,'+inv+'unpremultiply=inplace=1,'+inv
        vf+=f'scale={w}:{h}:force_original_aspect_ratio=decrease:flags=lanczos,format=yuva444p10le,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:color=black@0,tpad=stop_mode=clone:stop_duration=0.1'
        mov=d/'output.mov'
        hidden(['ffmpeg','-v','error','-n','-filter_threads','3','-threads','3','-i',movie,'-an','-map','0:v:0','-vf',vf,'-frames:v',str(count),'-c:v','prores_ks','-profile:v','4','-threads','4','-alpha_bits','16',mov],600)
        valid(mov,count)
        if not target.exists():mov.rename(target)
        return target

def good(kind,v):
    if kind=='text':return isinstance(v,str) and len(v)<=4096 and '\0' not in v
    if kind=='checkbox':return type(v)==bool
    if kind=='slider':return type(v) in (float,int) and math.isfinite(v) and abs(v)<=1e9
    if kind=='position':return isinstance(v,list) and len(v)==2 and all(type(x) in (float,int) and abs(x)<=100000 for x in v)
    if kind=='color':return isinstance(v,str) and re.fullmatch(r'#[A-Fa-f0-9]{6}',v)
    return False
def discover(identifier):
    if not re.fullmatch('[0-9a-f]{64}',identifier):raise ValueError('Invalid identifier')
    job=here/'Installed'/identifier
    panel=json.loads((job/'panel.json').read_bytes())
    project=(job/'source'/panel['project']).resolve()
    if not project.is_relative_to((job/'source').resolve()) or project.suffix.lower()!='.aep':raise ValueError('Invalid source')
    unknown=json.loads((job/'unknown.json').read_bytes())
    with tempfile.TemporaryDirectory(prefix='query-',dir=here) as tmp:
        output=Path(tmp)/'points.txt'
        spec=dict(project=str(project),seconds=panel['seconds'],controls=panel['controls'],hint=panel.get('hint'),name=panel['name'],unknown=unknown,output=str(output))
        worker=(here/'worker.txt').read_text()
        script=Path(tmp)/'query.jsx'
        body="""var cp=app.project.items.addComp("FilmCraft properties",src.width,src.height,src.pixelAspect,src.duration,src.frameRate);
 var layer=cp.layers.add(src),points=[];
 function visit(g){
  for(var j=1;g&&j<=g.numProperties;j++){
   var p=g.property(j);
   if(p.propertyType!=PropertyType.PROPERTY){visit(p);continue;}
   if(p.propertyValueType!=PropertyValueType.TwoD && p.propertyValueType!=PropertyValueType.TwoD_SPATIAL)continue;
   for(var i=0;i<spec.unknown.length;i++)if(spec.unknown[i].name==p.name)points.push([i,p.value[0],p.value[1]].join(","));
  }
 }
 visit(layer.essentialProperty);
 var out=File(spec.output);out.open("w");out.write(points.join(";"));out.close();"""
        script.write_text((worker[:worker.index('var dirty=')]+body+worker[worker.index(' app.exitCode=0;'):]).replace('JOB',json.dumps(spec)),encoding='utf8')
        log('Checking published point controls')
        sp.run([ae,'-m','-noui','-r',str(script)],stdout=sp.DEVNULL,stderr=sp.DEVNULL,timeout=60)
        points={}
        for row in output.read_text().split(';'):
            if not row:continue
            i,x,y=row.split(',')
            key=unknown[int(i)]['id']
            if key in points:raise ValueError('Ambiguous point')
            points[key]=[float(x),float(y)]
        if points:
            out=Path(tmp)/'points.json'
            out.write_text(json.dumps(points,allow_nan=False))
            out.replace(job/'points.json')
        log('Point controls confirmed',len(points))

if __name__=='__main__':
    try:
        if sys.argv[1:2]==['--points']:
            discover(sys.argv[2])
            sys.exit(0)
        r=json.loads(sys.stdin.buffer.read())
        if not re.fullmatch('mogrt:[0-9a-f]{64}',r['id']):raise ValueError('Invalid identifier')
        job=here/'Installed'/r['id'][6:]
        panel=json.loads((job/'panel.json').read_bytes())
        project=(job/'source'/panel['project']).resolve()
        if panel['id']!=r['id'] or not project.is_relative_to((job/'source').resolve()) or project.suffix.lower()!='.aep':raise ValueError('Invalid source')
        w,h=r['width'],r['height']
        count=round(panel['seconds']*30)
        if not (1<=count<=18000 and all(type(x)==int and 1<=x<=8192 for x in (w,h))):raise ValueError('Invalid dimensions')
        controls=[c for c in panel['controls'] if c['kind']!='unknown']
        if (job/'points.json').exists():
            points=json.loads((job/'points.json').read_bytes())
            for extra in json.loads((job/'unknown.json').read_bytes()):
                if extra['id'] in points:controls.append(dict(extra,kind='position',default=points[extra['id']]))
            controls.sort(key=lambda c:c['index'])
        changes=[]
        for field,c in zip(r['controls'],controls,strict=True):
            v=field['value']
            if field['id']!=c['id'] or not good(c['kind'],v):raise ValueError('Invalid property '+c['kind'])
            initial=c['default']
            if c['kind']=='color':
                initial='#'+''.join('%02x'%round(x*255) for x in initial[:3])
                v=v.lower()
            if c['kind']=='slider' and ((c.get('min')!=None and v<c['min']) or (c.get('max')!=None and v>c['max'])):raise ValueError('Outside slider limits')
            c['initial']=initial
            changes.append(None if initial==v else v)
        path=here/'Movies'
        path.mkdir(exist_ok=True)
        digest=hashlib.sha256(Path(__file__).read_bytes()+(here/'worker.txt').read_bytes()+json.dumps([r['id'],w,h,changes]).encode()).hexdigest()
        result=render(job,changes,path/(digest+'.mov'))
        log('Ready',result.name)
        print(json.dumps(str(result)))
    except Exception:
        log(traceback.format_exc())
        sys.exit(1)
