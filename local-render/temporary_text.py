"""Apply single-run edits to a temporary Premiere input. Based on T2 and Style11 only."""
import gzip,io,json,re,struct,uuid,base64,zipfile
MAX=64*1024*1024
def check(ok):
    if not ok:raise ValueError('Ambiguous or unsupported temporary graphic')
def read_run(b):
    # T2 and StyleA-D. Length-prefixed single-line style record.
    def u(i):return struct.unpack_from('<I',b,i)[0]
    def target(i):return i+u(i)
    def field(i):
        h=i-struct.unpack_from('<i',b,i)[0]
        check(0<=h<=len(b)-6)
        size,_,off=struct.unpack_from('<HHH',b,h)
        check(size>=6 and off>=4 and i+off<=len(b)-4)
        return i+off
    check(len(b)>=16 and u(0)==len(b)-12 and u(4)==0 and u(8)==0x11223344)
    root=target(field(target(12)))
    vec=target(field(root))
    check(u(vec)==1)
    slot=field(target(vec+4))
    pos=target(slot)
    n=u(pos)
    check(pos+4+n<len(b) and b[pos+4+n]==0)
    return b[pos+4:pos+4+n].decode('utf8'),slot,pos
def replace_run(b,value):
    old,slot,pos=read_run(b)
    data=value.encode('utf8')
    check(len(data)<=65536 and b'\0' not in data)
    buf=bytearray(b)
    cap=len(old.encode('utf8'))
    if len(data)<=cap:
        buf[pos:pos+4+cap]=struct.pack('<I',len(data))+data.ljust(cap,b'\0')
    else:
        buf.extend(b'\0'*(-len(buf)%4))
        struct.pack_into('<I',buf,slot,len(buf)-slot)
        buf.extend(struct.pack('<I',len(data))+data+b'\0')
        buf.extend(b'\0'*(-len(buf)%4))
        struct.pack_into('<I',buf,0,len(buf)-12)
    check(read_run(buf)[0]==value)
    return bytes(buf)
def edit_project(data,edits):
    zipped=data[:2]==b'\x1f\x8b'
    doc=gzip.GzipFile(fileobj=io.BytesIO(data)).read(MAX+1) if zipped else data
    check(len(doc)<=MAX and b'<PremiereData' in doc)
    seen=set()
    def sub(m):
        tag,encoded,end=m.groups()
        if b'Encoding="base64"' not in tag or len(encoded)>2**20:return m[0]
        try:
            buf=base64.b64decode(b''.join(encoded.split()),validate=True)
            text,_,_=read_run(buf)
        except (ValueError,struct.error):return m[0]
        if text not in edits:return m[0]
        check(text not in seen)
        seen.add(text)
        out=replace_run(buf,edits[text])
        # The original records use a distinct object token and a byte length plus 12.
        token=str(uuid.uuid4())[:-8]+format(len(out)+12,'08x')
        tag=re.sub(rb'BinaryHash="[0-9a-fA-F-]{36}"',b'BinaryHash="'+token.encode()+b'"',tag)
        return tag+base64.b64encode(out)+end
    result=re.sub(rb'(<StartKeyframeValue\b[^>]*>)([^<]+)(</StartKeyframeValue>)',sub,doc)
    if not seen:return data
    return gzip.compress(result,mtime=0) if zipped else result
def rewrite(data,update):
    dest=io.BytesIO()
    with zipfile.ZipFile(io.BytesIO(data)) as z,zipfile.ZipFile(dest,'w',compression=zipfile.ZIP_DEFLATED) as output:
        names=z.namelist()
        check(len(names)<=512 and len(set(names))==len(names) and sum(x.file_size for x in z.infolist())<=MAX)
        for info in z.infolist():
            name=info.filename
            check(not name.startswith(('/','\\')) and ':' not in name and '..' not in name.replace('\\','/').split('/'))
            output.writestr(name,update(name,z.read(info)))
    return dest.getvalue()
def prepare(data,controls):
    modified=[c for c in controls if c['value']!=c['initial']]
    if not modified:return data
    edits={}
    for c in modified:
        check(c['kind']=='text' and isinstance(c['value'],str) and isinstance(c['initial'],str) and '\0' not in c['value'])
        check(sum(1 for p in controls if p['initial']==c['initial'])==1)
        edits[c['initial']]=c['value']
    def member(name,blob):
        if name=='definition.json':
            doc=json.loads(blob)
            for c in doc.get('clientControls',[]):
                if c.get('type')!=6 or c.get('hidden'):continue
                for row in c.get('value',{}).get('strDB',[]):
                    v=row.get('str')
                    if v in edits:row['str']=edits[v]
            if 'capsuleID' in doc:doc['capsuleID']=str(uuid.uuid4())
            return json.dumps(doc,ensure_ascii=False,separators=(',',':')).encode()
        if name=='project.prgraphic':
            return rewrite(blob,lambda path,raw:edit_project(raw,edits) if path.lower().endswith('.prproj') else raw)
        return blob
    return rewrite(data,member)
