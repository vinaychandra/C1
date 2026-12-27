"""Independent checks on the proposed Markdown ABI. No CPU implementation required."""
from pathlib import Path
import re
import struct

ROOT = Path(__file__).resolve().parents[1]
SPEC = (ROOT/'DRAFT2-ISA.md').read_text()
assert __debug__, 'Run without -O'
assert '### 6.3' in SPEC, 'Missing stack ABI'


def section(start, end):
    return SPEC.split(start,1)[1].split(end,1)[0]


def codes(text):
    values = []
    for field in re.findall(r'^\| (`[^|]+) \|', text, re.M):
        for a,b in re.findall(r'`([\dA-F]{2})`(?:–`([\dA-F]{2})`)?', field):
            values.extend(range(int(a,16),int(b or a,16)+1))
    assert len(values) == len(set(values)), 'overlapping assignments'
    return set(values)


primary = codes(section('### 2.2','### 2.3'))
sys = codes(section('### 2.4','### 2.5'))
old = (ROOT/'DRAFT1.md').read_text().split('### 16e —')[1]
old_p = codes(old.split('| Primary |')[1].split('Reuse the published')[0])
old_s = codes(old.split('| SYSTEM selector |')[1].split('SYSTEM requires')[0])
assert primary == old_p - {0x14,0x15,0x19,0x1B,0x1D} | {7,0x3D,0x3E,0x3F,0x5D,0x5E}
assert sys == {0,1,3,0x14,0x30,0x31,0x32,0x33}
assert old_s - sys == {2,4,32,33,*range(8,20)}
assert not re.search(r'(?i)\bpending\b',section('### 2.2','### 2.5'))
forms = re.findall(r'^\| `([\dA-F]{4})` \| ([A-Z._]+) \| ([^|]+) \| ([^|]+) \|',section('### 6.3','### 6.4'),re.M)
routes = re.findall(r'^\| `([\dA-F]{4})` \| ([A-Z._]+) \|',section('### 6.4','## 7.'),re.M)
assert routes == [(f'{i:04X}',n) for i,n in enumerate(('YIELD','EXIT','IRQ.RETURN','IRQ.SCHEDULE','IRQ.RETRY'))]
assert len(forms)==26 and len(set(k for k,*_ in forms))==len(forms)==len(set(n for k,n,*_ in forms))
assert all(s.split()[-1]=='status' for k,n,i,s in forms)
for k,n,i,s in forms:
    w=(0xe0300000 | int(k,16)).to_bytes(4,'little')
    assert w[2:]==b'\x30\xe0' and int.from_bytes(w[:2],'little')==int(k,16)
    assert len(i.split())<=8 and len(s.split())<=5
print('Inventory:',len(primary),'primaries,',len(sys),'SYSTEM selectors,',len(forms),'request forms')

selectors={}
for g,a,b,ops in re.findall(r'^\| (INT|FP|FP.SAT|Scalar inline) \| `([0-9A-F]+)–([0-9A-F]+)` \| [^|]* \| `([^`]+)`',SPEC,re.M):
    r=range(int(a,16),int(b,16)+1)
    assert len(r)==len(ops.split())
    for i,op in zip(r,ops.split()):
        assert (g,i) not in selectors
        selectors[g,i]=op
for g,ranges in {'INT':[(69,90),(103,138),(167,167),(172,173),(192,196)],'FP':[(91,102),(139,166),(168,171),(174,187)],'FP.SAT':[(0,7)],'Scalar inline':[(64,86)]}.items():
    assert {i for gg,i in selectors if gg==g}=={i for lo,hi in ranges for i in range(lo,hi+1)}
assert {i for (g,i),op in selectors.items() if g=='INT' and op.startswith(('div','rem'))}=={*range(109,113),*range(127,131)}
variants = {7*i+j for i in range(9) for j in range(7)}
assert {v+128 for v in variants}==primary.intersection(range(128,191))
words=[int(x,16) for x in re.findall(r'\| `0x([0-9A-F]{8})` \|',section('### 2.5','## 3.'))]
fields=[(32,7),(4,-7),(8,106<<16),(9,160<<16),(65,65536+304),(97,3),(17,2),(19,3),(60,0),(60,5),(60,31),(45,(80<<14)+(70<<5)+31),(46,3),(87,7),(88,3),(89,0),(90,7),(91,-2),(92,0),(23,70),(47,3)]
assert words==[(o<<24)|(v&0xffffff) for o,v in fields]
assert 0x1004+0xbffbff*4==0x3000000 and (31<<34)+1024==0x7c00000400
assert (0x1004 & ~7)+8*3==0x1018
print('Checked',len(selectors),'numeric/scalar entries,',len(variants),'atomic variants,',len(words),'example words')
for paragraph in SPEC.split('\n\n'):
    rows=[r for r in paragraph.splitlines() if r.startswith('|')]
    if rows: assert len({r.count('|') for r in rows})==1,rows[:1]
scenarios=re.findall(r'^\| ([A-Z]\d+) \|',section('## 10.','### 10.1'),re.M)
assert len(scenarios)==len(set(scenarios))==35
print('Unique conformance IDs:',len(scenarios))

# Advisory ledger is an independent coverage check, not a normative input.
log = (ROOT/'DRAFT2.md').read_text()
ledger = log.split('| Old primary (hex)')[1].split('**Not yet encoded')[0]
prior_p, prior_s = ledger.split('| Old SYSTEM selector (hex)')
assert codes(prior_p)==old_p and codes(prior_s)==old_s
assert len([r for r in section('## 10.','### 10.1').splitlines() if r.startswith('|')])==len(scenarios)+2
# A set comparison cannot detect exchanged meanings. Check paired changes too.
for lhs,rhs in [('`02`, `07`','DROP, DROP.X'), ('`16`','RETURN | U24 count 0 or 1'),
                ('`3D`','LOCALS.RESERVE | U24 count'),
                ('`3E`, `5D`','TABLE.STORE.CAP, TABLE.STORE.CAP.X'),
                ('`3F`, `5E`','TABLE.SET.SIZE, TABLE.SET.SIZE.X'),
                ('`03`','CONTEXT.SWITCH | `target_ref → status`'),
                ('`30`','Checked request'),('`31`','Restricted handoff'),
                ('`32`','Event read'),('`33`','Device register access'),('0024','GRANT_REVOKED')]:
    assert '| '+lhs+' | '+rhs in SPEC,(lhs,rhs)
assert struct.pack('<I',words[0]).hex()=='07000020'
for disp in (-(1<<23),-1,0,1,(1<<23)-1):
    for pc in (0x8000000,0x8000004):
        bits = (0x61<<24) | (disp & 0xffffff)
        recovered = int.from_bytes(struct.pack('<I',bits)[:3],'little',signed=True)
        assert recovered==disp and (pc&~7)+8*recovered==0x8000000+8*disp
families = {name:sum(1 for g,i in selectors if g==name) for name in ('INT','FP','FP.SAT','Scalar inline')}
assert selectors['INT',106]=='add' and selectors['FP',160]=='add'
assert selectors['Scalar inline',65]=='i64.load'
assert set(int(a,16) for a in re.findall(r'^\| `(\w{4})` \|',section('### 6.3','### 6.4'),re.M))=={1,2,3,4,16,17,18,19,32,33,34,35,48,49,50,51,52,64,65,66,67,68,80,81,96,97}
print('Historical and advisory ledgers agree; paired forms and signed P24 boundary checks passed')
