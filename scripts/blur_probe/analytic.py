"""Exact integration on piecewise linear paths, times in milliseconds."""
from quality import np, samples, axis, kernel, benchmark

def integrate(path, t, n, events, stats=None):
    ages = np.unique(np.r_[np.linspace(0,72,n+1),12,np.clip(t-np.array(events),0,72)])
    if stats is not None:
        # Start with <= 2ms intervals, refine where the midpoint deviates.
        v = path(t-ages)
        tests = len(v)
        while True:
            mid = (ages[1:]+ages[:-1])*.5
            m = path(t-mid)
            tests += len(m)
            split = abs(m-(v[1:]+v[:-1])*.5)>0.0001
            if not split.any(): break
            times = np.r_[ages,mid[split]]
            order = times.argsort()
            ages,v = times[order],np.r_[v,m[split]][order]
        stats.append((len(v)-1,tests))
        x = v-v[0]
    else:
        x = path(t-ages)-path(t)
    # Split whenever the bilinear basis changes slope.
    lo = np.minimum(x[:-1],x[1:])
    hi = np.maximum(x[:-1],x[1:])
    i,j = np.where((lo[:,None]<axis)&(axis<hi[:,None]))
    crossings = ages[i]+(axis[j]-x[i])*np.diff(ages)[i]/np.diff(x)[i]
    a = np.unique(np.r_[ages,crossings])
    y = np.interp(a,ages,x)
    h = np.diff(a)
    z = h/24
    # Exponential centroid as a fraction of segment length.
    f = .5-z/12+z**3/720-z**5/30240
    assert z.max()<.1
    tail = .12*np.exp(-a[:-1]/24)*(-np.expm1(-z))/(1-np.exp(-3))
    main = .88*h/12*(a[1:]<=12)
    k = kernel(y[:-1]+np.diff(y)*(main*.5+tail*f)/(main+tail),main+tail)
    assert abs(k.sum()-1)<1e-10 and k.min()>=0
    return k

def compare(name,path,times,gram):
    errors=[]
    stats=[]
    for t in times:
        def midpoint(n,m):
            return .88*samples(path,t,n)+.12*samples(path,t,m,True)
        ref = midpoint(65536,65536)
        events = [100] if name.startswith('scroll') else [0]
        errors.append(np.array([midpoint(128,768),*(integrate(path,t,n,events) for n in (72,288,864)),integrate(path,t,36,events,stats)])-ref)
    def rms(e):
        return 255*np.sqrt(np.maximum(0,((e@gram)*e).sum(-1))).mean(0)
    print(name,np.mean(stats,axis=0), rms(np.array(errors)),rms(np.diff(errors,axis=0)))

if __name__ == '__main__':
    benchmark(compare)
