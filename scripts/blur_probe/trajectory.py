"""Compare bounded 2D kernels with dense bilinear sampling. Time in ms."""
import numpy as np

def raster(p,w):
    out=np.zeros(1024*1024)
    i=np.floor(p).astype(int)
    for x in (0,1):
        for y in (0,1):
            q=i+[x,y]
            np.add.at(out,q[:,0]*1024+q[:,1],w*(1-abs(p-q)).prod(1))
    return out

def reduce(p,w,importance):
    m=importance/importance.sum()
    edges=np.cumsum(m)
    b=np.linspace(0.,1.,128)
    # Integrate mass and moments up to each stratum boundary.
    v=np.column_stack([w,p*w[:,None]])
    c=np.array([np.interp(b,np.r_[0.,edges],np.r_[0.,a.cumsum()]) for a in v.T])
    r=np.diff(c).T
    return raster(r[:,1:]/r[:,:1],r[:,0])

if __name__=='__main__':
    t=(np.arange(65536)+.5)*160/65536
    w=.36*(1+np.cos(np.pi*np.minimum(t/18,1)))/18+.30*4*(1-t/160)**3/160
    w/=w.sum()
    for name,p in [('diagonal',[t,t]),('turn',[40*np.sin(t/20),40*(1-np.cos(t/20))]),('fast',[3*t,0*t])]:
        p=np.array(p).T
        ref=raster(p,w)
        ds=np.linalg.norm(np.gradient(p,axis=0),axis=1)
        for label,imp in [('time',np.ones_like(w)),('energy',w),('balanced',np.sqrt(ds*w))]:
            approx=reduce(p,w,imp)
            print(name,label,'L2',round(np.linalg.norm(approx-ref),6))
