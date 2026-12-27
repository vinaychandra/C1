"""Small falsifiable models, not a CPU or a full interoperability test."""
from itertools import permutations
from struct import pack_into, unpack_from

assert __debug__, 'Run without -O'

def check_waits():
    # A speculative selection is not an actual wakeup. This trace fails if
    # withdrawal changes the mapping alone without serializing the queue.
    assert race(('begin','revoke','commit')) == ('revoked','notified',1)
    assert race(('begin','commit','revoke')) == ('notified','waiting',1)
    outcomes = set()
    trials = 0
    for order in permutations(('begin','commit','revoke','timeout','cleanup')):
        if order.index('commit') < order.index('begin'):
            continue
        result = race(order)
        first = next(x for x in order if x in ('revoke','timeout','commit'))
        expected = {'revoke': ('revoked','notified',1),
                    'timeout': ('timeout','notified',1),
                    'commit': ('notified','waiting',1)}[first]
        assert result == expected,(order,result,expected)
        outcomes.add(result)
        trials += 1
    print('G2: notify/revoke/timeout:',trials,'schedules;',len(outcomes),'outcomes')

def race(order):
    # A and B alias one word, but hold separate grant lifetimes.
    version = 1
    live = True
    a, b = 'waiting', 'waiting'
    count = 0
    for action in order:
        if action == 'begin':
            observed = version
            pick_a = live and a=='waiting'
        elif action == 'revoke':
            live = False
            version += 1  # withdrawal invalidates every tentative selection
        elif action == 'timeout' and live and a=='waiting':
            a = 'timeout'
            version += 1
        elif action == 'cleanup' and not live and a=='waiting':
            a = 'revoked'
            version += 1
        elif action == 'commit':
            if observed != version:
                pick_a = live and a=='waiting'
            if pick_a:
                a = 'notified'
            else:
                b = 'notified'
            count += 1
            version += 1
    return ('revoked' if not live and a=='waiting' else a,b,count)

check_waits()

def check_boot():
    # Fixture: one memory map and an opaque input. Offsets are in binding 0.
    info = bytearray(65536)
    pack_into('<8sQQ',info,0,b'WASMBOOT',2<<32,256)
    pack_into('<QQQ',info,64,0x8000000000010000,0x8000000000030000,0)
    pack_into('<QQQ',info,128,256,4,32)
    pack_into('<QQ',info,192,384,4)
    for j,(base,size,attrs) in enumerate(((0,65536,2),(65536,65536,1),
            (131072,65536,0x101),(1<<63,262144,3))):
        pack_into('<4Q',info,256+32*j,base,size,attrs,0)
    info[384:388]=b'cold'
    assert header(info)==b'cold'
    info[384:388]=b'warm'
    assert header(info)==b'warm'
    for where,bad in [(8,1<<32),(16,128),(128,257),(136,2**64-1),
                      (144,31),(192,300),(192,65535),(264,0),(288,32)]:
        image=info.copy()
        pack_into('<Q',image,where,bad)
        assert header(image) is None,(where,bad)
    print('B1 subset: cold/warm header and nine invalid layouts')

def header(buf):
    if len(buf)<256:
        return None
    magic,version,length = unpack_from('<8sQQ',buf)
    start,count,stride = unpack_from('<QQQ',buf,128)
    data,size = unpack_from('<QQ',buf,192)
    if magic!=b'WASMBOOT' or version>>32!=2 or length<256:
        return None
    if stride<32 or stride%32 or start%32:
        return None
    ranges = [(0,length), (start,start+stride*count)]
    if size:
        ranges.append((data,data+size))
    ranges.sort()
    if any(end>len(buf) for _,end in ranges):
        return None
    if any(a[1]>b[0] for a,b in zip(ranges,ranges[1:])):
        return None
    end=0
    for j in range(count):
        base,n,attr,_=unpack_from('<4Q',buf,start+j*stride)
        if not n or base<end or base+n>1<<64 or not attr&255:
            return None
        end=base+n
    return bytes(buf[data:data+size]) if size else b'' 

check_boot()

def context_tests():
    # Compare a general scheduler's context identity to a one-use IRQ suspension.
    for order in permutations(('irq_return','switch')):
        state=Context()
        for n,action in enumerate(order):
            token=state.original if action=='irq_return' else None
            assert state.activate(True,token)==('success' if not n else 'unavailable')
        state.suspend()
        assert state.activate(True,state.original)=='unavailable'
        assert state.activate(False,None)=='unavailable'
        assert state.activate(True,None)=='success'
        state.retire()
        assert state.activate(True,None)=='terminated'
        assert state.activate(False,None)=='unavailable'
        state.release()
        assert state.activate(True,None)=='unavailable'
    print('C1/C4/C7/Q4 subset: both activation orders, stale continuation and release')

class Context:
    def __init__(self):
        self.original = self.suspension = 1
        self.state = 'suspended'

    def activate(self, authorized, token):
        if not authorized or (token is not None and token != self.suspension):
            return 'unavailable'
        if self.state == 'terminated':
            return 'terminated'
        if self.state != 'suspended':
            return 'unavailable'
        self.state = 'running'
        return 'success'

    def suspend(self):
        assert self.state == 'running'
        self.suspension += 1
        self.state = 'suspended'

    def retire(self):
        self.state = 'terminated'

    def release(self):
        assert self.state == 'terminated'
        self.state = None  # no object, not a fourth execution state

context_tests()

def check_decode():
    observed=[]
    def load():
        observed.append('read')
        raise OSError('fixture memory fault')
    assert classify(0xc5000001,0,0,load)=='illegal' and not observed
    assert classify(0xc5000001,8,0,load)=='physical' and len(observed)==1
    assert classify(0x61ffffff,0,0,load)=='illegal' and len(observed)==1
    assert classify(0x61000000,0,2**64-8,load)=='illegal' and len(observed)==1
    for v in range(256):
        assert classify(0xbf000000,0,8,lambda: (0,v<<32))==('ok' if v<63 else 'illegal')
    assert classify(0x61000000,0,8,lambda:(9,1<<60))=='ok'  # inert padding at execution
    assert classify(0xe0140000,0,8,load)=='query'
    assert classify(0xe0140001,0,8,load)=='illegal'
    print('D1/D2 subset: feature before record, range overflow, 256 atomic tags, query fields')

def classify(word,features,pc,load):
    # Only the four instruction shapes used in these ordering probes.
    primary=word>>24
    if primary==0xe0:
        return 'query' if word==0xe0140000 else 'illegal'
    assert primary in (0x61,0xbf,0xc5)
    if primary==0xc5 and not (features & 8):
        return 'illegal'
    displacement=((word & 0xffffff)^0x800000)-0x800000
    addr=(pc & ~7)+displacement*8
    size=8 if primary==0xc5 else 16
    if addr<0 or addr+size>2**64:
        return 'illegal'
    try:
        record=load()
    except OSError:
        return 'physical'
    if primary==0xbf and ((record[1]>>32)&255)>=63:
        return 'illegal'
    return 'ok' 

check_decode()

def registration_checks():
    # Notification on an empty queue still defeats a stale registration.
    assert register(('publish','notify'))=='mismatch'
    assert register(('revoke',))=='revoked'
    assert register(())=='waiting'
    print('Registration: early notification, revoked grant and ordinary wait')

def register(events):
    start=version=1
    live=True
    value=0
    for e in events:
        if e=='publish':
            value=1
        if e=='notify':
            version+=1
        if e=='revoke':
            live=False
            version+=1
    if version!=start:
        if not live:
            return 'revoked'
        if value!=0:
            return 'mismatch'
    return 'waiting'

registration_checks()
