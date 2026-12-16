"""Run from repo root with Python, numpy and Pillow. All times in ms."""
import numpy as np
from PIL import Image
from pathlib import Path
import sys
hz = int(sys.argv[1]) if len(sys.argv)>1 else 120
density = int(sys.argv[2]) if len(sys.argv)>2 else 128

R = 256
axis = np.arange(-R, R + 1)
u = np.linspace(0, 1, 65537)
bx = 3*(1-u)**2*u*.22 + 3*(1-u)*u**2*.36 + u**3
by = 1-(1-u)**3

def drawer(t):
    return 320*np.interp(t/700, bx, by)

def kernel(x, w):
    j = np.floor(x).astype(int)
    f = x-j
    assert abs(j).max() < R
    return np.bincount(np.r_[j,j+1]+R, np.r_[w*(1-f),w*f], minlength=len(axis))

def samples(path, t, n, tail=False):
    age = (np.arange(n)+.5)*(72 if tail else 12)/n
    w = np.exp(-age/24) if tail else np.ones(n)
    return kernel(path(t-age)-path(t), w/w.sum())

def pack(k):
    # One filtered fetch at the centroid exactly reconstructs each adjacent pair.
    i = np.flatnonzero(k)
    j = np.arange(i[0],i[-1]+1,2)
    w = k[j]+k[j+1]
    j, w = j[w>0], w[w>0]
    return kernel(axis[j]+k[j+1]/w,w), len(j)

def run(name, path, times, gram):
    errors, costs = {}, {}
    for t in times:
        main = samples(path,t,4096)
        tail = samples(path,t,4096,True)
        ref = .88*main+.12*tail
        def score(label,k,cost):
            assert abs(k.sum()-1)<1e-8 and k.min()>=-1e-10
            errors.setdefault(label,[]).append(k-ref)
            costs.setdefault(label,[]).append(cost)
        for n in (8,12,16):
            score(f'{n}+4',.88*samples(path,t,n)+.12*samples(path,t,4,True),n+4)
        for n in (32,128):
            k,c = pack(samples(path,t,n))
            score(f'pair{n}+4',.88*k+.12*samples(path,t,4,True),c+4)
            k,c = pack(.88*samples(path,t,n)+.12*samples(path,t,n*6,True))
            score(f'pair{n} all',k,c)
        # Fixed budget. Select the highest-mass pairs, then redistribute omitted
        # texels to nearby retained texels with linear weights.
        k = .88*samples(path,t,density)+.12*samples(path,t,6*density,True)
        # Tail on each side starts next to the exact head. Each block uses
        # the mean of B consecutive texels, paired by bilinear filtering on
        # a decimated texture only if aligned (here count one fetch per block).
        support = np.flatnonzero(samples(path,t,density))
        lo,hi = support[0],support[-1]
        for b in (4,6,8):
            approx = k.copy()
            cost = (hi-lo+2)//2
            for side in (approx[:lo][::-1],approx[hi+1:]):
                active = np.flatnonzero(side)
                if not len(active): continue
                for j in range(0,active[-1]+1,b):
                    side[j:j+b] = side[j:j+b].mean()
                    cost += 1
            score(f'box-{b}',approx,cost)
        span = np.ptp(path(t-np.linspace(0,12,33)))
        exponent = .5+.2*np.clip((span-12)/14,0,1)
        for budget in (8,12,16,24,32,48,64):
            full,count = pack(k)
            if count <= budget:
                score(f'head-{budget}',full,count)
            else:
                # Preserve the spatial support of the main shutter, including turns.
                support = np.flatnonzero(samples(path,t,density))
                head = np.zeros_like(k)
                head[support[0]:support[-1]+1] = k[support[0]:support[-1]+1]
                _, used = pack(head)
                if used+4 > budget:
                    used, head = 0, np.zeros_like(k)
                rest = k-head
                dist = np.sqrt(rest)
                edges = np.r_[0,np.cumsum(dist)/dist.sum()]
                bounds = np.linspace(0,1,budget-used+1)[:,None]
                part = np.diff(np.clip(bounds-edges[:-1],0,np.diff(edges)),axis=0)
                part *= rest/np.maximum(1e-18,np.diff(edges))
                mass = part.sum(1)
                score(f'head-{budget}',head+kernel(part@axis/mass,mass),budget)
            # Equal transformed probability strata, each represented by its center of mass.
            for label,dist in [('auto',k**exponent),('mass',k),('sqrt',np.sqrt(k)),('pow70',k**.70),('pow80',k**.80)]:
                edges = np.r_[0,np.cumsum(dist)/dist.sum()]
                bounds = np.linspace(0,1,budget+1)[:,None]
                part = np.diff(np.clip(bounds-edges[:-1],0,np.diff(edges)),axis=0)
                part *= k/np.maximum(1e-18,np.diff(edges))
                mass = part.sum(1)
                full,count = pack(k)
                if count <= budget:
                    score(f'{label}-{budget}',full,count)
                else:
                    score(f'{label}-{budget}',kernel(part@axis/mass,mass),budget)
            if budget > 16: continue
            first = np.flatnonzero(k)[0]
            j = np.arange(first,len(k)-1,2)
            j = j[k[j]+k[j+1]>0]
            j = j[np.argsort(-(k[j]+k[j+1]),kind='stable')[:budget]]
            keep = np.sort(np.r_[j,j+1])
            x = np.interp(axis,axis[keep],np.arange(len(keep)))
            a = x.astype(int)
            reduced = np.zeros_like(k)
            np.add.at(reduced,keep[a],k*(1-(x-a)))
            np.add.at(reduced,keep[np.minimum(a+1,len(keep)-1)],k*(x-a))
            score(f'top{budget}',reduced,len(j))
    print(name,'mean/max taps, RMS, p95 frame RMS, delta-error RMS')
    for label,rows in errors.items():
        e = np.array(rows)
        def rms(d):
            return 255*np.sqrt(np.maximum(0,((d@gram)*d).sum(1)))
        r = rms(e)
        print(f'{label:12} {np.mean(costs[label]):5.1f}/{max(costs[label]):3} {np.mean(r):7.4f} {np.percentile(r,95):7.4f} {np.mean(rms(np.diff(e,axis=0))):7.4f}')

def benchmark(run):
    gold = Path('testdata/gold')
    for dim in (1,0):
        # Exact linear RGB squared error via autocorrelation, circular shifts.
        corr = []
        for file in ('history-0-s1-0.png','flat-page-1-420.png','root-still-push-900x640-s1-left-open.png'):
            rgb = np.asarray(Image.open(gold/file).convert('RGB'))/255
            rgb = np.where(rgb<=.04045,rgb/12.92,((rgb+.055)/1.055)**2.4)
            power = abs(np.fft.fft(rgb,axis=dim))**2
            c = np.fft.ifft(power.mean(axis=(1-dim,2))).real/rgb.shape[dim]
            corr.append(c[np.subtract.outer(axis,axis)%len(c)])
        gram = np.mean(corr,axis=0)
        if dim:
            run('drawer',drawer,np.arange(1,int(.7*hz)+1)*1000/hz,gram)
            run('turn',lambda t: -50*np.exp(-np.maximum(t,0)/95)*np.cos(np.maximum(t,0)*.065),np.arange(1,int(.26*hz)+1)*1000/hz,gram)
        else:
            for v in (.5,1,2,3):
                run(f'scroll {v} + stop',lambda t: v*np.minimum(t,100),np.arange(1,int(.175*hz)+1)*1000/hz,gram)

if __name__ == '__main__':
    benchmark(run)
