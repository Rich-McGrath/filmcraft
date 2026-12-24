"""Make a half-size monitor copy of a local completed FilmCraft title."""
from pathlib import Path
import json,re,sys,subprocess as sp,tempfile
from fractions import Fraction
root=Path(__file__).resolve().parent
def info(p):
    data=sp.check_output(['ffprobe','-v','error','-select_streams','v:0','-show_streams','-of','json',p],timeout=30)
    return json.loads(data)['streams'][0]
def main():
    path=Path(sys.argv[1]).resolve(strict=True)
    if path.parent!=root/'Movies' or not re.fullmatch(r'[a-f0-9]{64}\.mov',path.name):raise ValueError('Invalid cache key')
    dest=root/'Preview'/path.name
    dest.parent.mkdir(exist_ok=True)
    if dest.exists():return
    src=info(path)
    w,h=src['width'],src['height']
    if min(w,h)<2 or w%2 or h%2:return
    with tempfile.TemporaryDirectory(dir=dest.parent) as tmp:
        out=Path(tmp)/'monitor.mov'
        sp.run(['ffmpeg','-v','error','-nostdin','-i',path,'-map','0:v:0','-an','-vf','scale=iw/2:ih/2:flags=lanczos,format=yuva444p10le','-c:v','prores_ks','-profile:v','4','-threads','6','-alpha_bits','16',out],timeout=600,check=True)
        v=info(out)
        if (v['width']*2,v['height']*2)!=(w,h) or v['nb_frames']!=src['nb_frames'] or Fraction(v['avg_frame_rate'])!=Fraction(src['avg_frame_rate']) or 'a' not in v['pix_fmt']:raise ValueError('Preview mismatch')
        if not dest.exists():out.rename(dest)
if __name__=='__main__':main()