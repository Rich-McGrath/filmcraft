from pathlib import Path
from temporary_text import *
import xml.etree.ElementTree as E
root=Path(__file__).resolve().parent.parent/'outputs'
def runs(doc):
    for v in E.fromstring(gzip.decompress(doc)).iter('StartKeyframeValue'):
        b=base64.b64decode(v.text)
        if b[8:12]==bytes.fromhex('44332211'):
            try:yield read_run(b)[0]
            except ValueError:continue
def project(z):
    with zipfile.ZipFile(io.BytesIO(z)) as f:
        with zipfile.ZipFile(io.BytesIO(f.read('project.prgraphic'))) as sub:return sub.read(sub.namelist()[0])
raw=(root/'Tier1/02-native-graphic.mogrt').read_bytes()
for doc in [project(raw)]+[p.read_bytes() for p in sorted((root/'Style11').glob('Style?.prproj'))]:
    key,=runs(doc)
    for value in ['Victory','Longer line of text in English and Japanese \u65e5\u672c\u8a9e']:
        assert list(runs(edit_project(doc,{key:value})))==[value]
key,=runs(project(raw))
a=dict(kind='text',initial=key,value='Victory')
assert list(runs(project(prepare(raw,[a]))))==['Victory']
try:prepare(raw,[a,a])
except ValueError:pass
else:raise AssertionError()
print('PASS T2, Style A-D, shorter and longer UTF8, nested package, duplicate control rejection')
