use super::*;
use std::f64::consts::{FRAC_PI_2, PI, TAU};

fn p(x:f32,y:f32) -> Point<Px> { Point::new(Px(x),Px(y)) }

fn rect(s:&mut Sketch,x:f32,y:f32,w:f32,h:f32) {
    s.move_to(p(x,y));
    s.line_to(p(x+w,y));
    s.line_to(p(x+w,y+h));
    s.line_to(p(x,y+h));
    s.close();
}

fn close(a:P,b:P) {
    for i in 0..2 { assert!((a[i]-b[i]).abs()<1e-7, "{a:?} vs {b:?}"); }
}

fn arch() -> Sketch {
    let mut s = Sketch::new();
    s.cubic_to(p(0.,100.),p(100.,100.),p(100.,0.));
    s
}

fn area(p:&Path) -> f64 {
    p.edges.iter().map(|e| {
        let [x,y,u,v] = e.map(f64::from);
        (x+u)*(v-y)*0.5
    }).sum::<f64>().abs()
}

#[test]
fn horizontal_edges_survive_rotation_after_union_and_subtraction() {
    let mut s = Sketch::new();
    rect(&mut s,0.,0.,8.,5.);
    rect(&mut s,3.,0.,8.,5.);
    for (rule,expected) in [(FillRule::EvenOdd,30.),(FillRule::NonZero,55.)] {
        let path = s.clone().fill(rule).unwrap();
        for angle in [0.4f32,1.5, std::f32::consts::FRAC_PI_2] {
            let turned = path.rotated(p(5.,5.),angle.sin_cos());
            assert!((area(&turned)-expected).abs()<1e-4);
        }
    }
}

#[test]
fn analytic_extrema_include_quadratics_and_ellipses() {
    assert_eq!(arch().curve_bounds(),Some([0.,0.,100.,75.]));
    let mut s = Sketch::new();
    s.quad_to(p(10.,-20.),p(20.,0.));
    assert_eq!(s.curve_bounds(),Some([0.,-10.,20.,0.]));
    let mut s = Sketch::new();
    s.move_to(p(-40.,0.));
    s.arc_to(p(40.,20.),0.,false,true,p(40.,0.));
    let b = s.curve_bounds().unwrap();
    close([b[0],b[1]],[-40.,-20.]);
    close([b[2],b[3]],[40.,0.]);
}

#[test]
fn perspective_inverse_jacobian_and_finite_motion() {
    let t = PathTransform::rotation(0.3)
        .then(PathTransform::scale(-1.5,0.7))
        .then(PathTransform::turn_y(0.7,250.).unwrap())
        .then(PathTransform::translation([200.,-20.]));
    let inv = t.inverse().unwrap();
    let mag = t.magnification([-80.,-80.,80.,80.]).unwrap();
    for x in -7..=7 {
        for y in -7..=7 {
            let q = [f64::from(x)*10.,f64::from(y)*10.];
            let d = [19.,-23.];
            let v = t.map(q).unwrap();
            close(inv.map(v).unwrap(),q);
            close(t.displacement(q,d).unwrap(),sub(t.map(add(q,d,1.)).unwrap(),v));
            let j = t.jacobian(q).unwrap();
            for k in 0..2 {
                let mut h=[0.,0.];
                h[k]=1e-5;
                let delta = sub(t.map(add(q,h,1.)).unwrap(),t.map(sub(q,h)).unwrap());
                close(j[k],delta.map(|z| z/2e-5));
                assert!(dot(j[k],j[k]).sqrt()<=mag);
            }
        }
    }
}

#[test]
fn relative_origins_keep_subpixels_and_share_geometry() {
    let mut s = Sketch::new();
    rect(&mut s,0.,0.,8.,8.);
    let mut g = s.retained_fill(FillRule::NonZero).unwrap();
    let at = g.prepare(&PathSpace::default(),1.).unwrap();
    let t = PathTransform::relative([1e10+0.25,1e10+0.5],[1e10,1e10]);
    let moved = g.prepare(&PathSpace::new(t),2.).unwrap();
    assert!(Arc::ptr_eq(at.path().edges(),moved.path().edges()));
    close(moved.hit([1.,2.]).unwrap(),[0.75,1.5]);
    assert_eq!(moved.hit([0.125,1.]),None);
    assert!(at.hit([0.125,1.]).is_some());
}

#[test]
fn nested_clip_is_not_its_screen_bounding_box() {
    let mut s = Sketch::new();
    rect(&mut s,-40.,-40.,80.,80.);
    rect(&mut s,-1.,-1.,2.,2.);
    let mut g=s.retained_fill(FillRule::EvenOdd).unwrap();
    let outer = PathTransform::rotation(0.65).then(PathTransform::translation([80.,100.]));
    let inner = PathTransform::scale(-1.0,1.0);
    let space = PathSpace::new(outer).clipped([-10.,-5.,10.,5.]).child(inner).clipped([-8.,-8.,8.,8.]);
    let path = g.prepare(&space,2.).unwrap();
    assert!((area(path.path())-156.).abs()<1e-3);
    for local in [[0.,0.],[9.,1.],[1.,6.]] {
        assert!(path.hit(space.transform().map(local).unwrap()).is_none());
    }
    let world = outer.map([-7.,4.]).unwrap();
    close(space.local_point(world).unwrap(),[7.,4.]);
    close(path.hit(world).unwrap(),[7.,4.]);
}

#[test]
fn projected_path_and_inverse_use_same_snapshot() {
    let mut s = Sketch::new();
    rect(&mut s,0.,0.,160.,90.);
    let mut g=s.retained_fill(FillRule::NonZero).unwrap();
    let t=PathTransform::turn_y(0.83,400.).unwrap().around([80.,45.]);
    let path=g.prepare(&PathSpace::new(t),2.).unwrap();
    for i in 1..16 {
        let q=[f64::from(i)*10.,25.];
        close(path.hit(t.map(q).unwrap()).unwrap(),q);
    }
    assert!(path.hit(t.map([161.,40.]).unwrap()).is_none());
}

#[test]
fn invalid_and_singular_inputs_fail_without_poisoning_cache() {
    let mut g=arch().retained_fill(FillRule::EvenOdd).unwrap();
    assert!(PathTransform::turn_y(FRAC_PI_2,400.).is_none());
    let first=g.prepare(&PathSpace::default(),1.).unwrap();
    for t in [PathTransform::scale(1.,0.),PathTransform::perspective(-0.02,0.),PathTransform::rotation(f64::NAN)] {
        assert!(g.prepare(&PathSpace::new(t),1.).is_err());
    }
    for v in [0.,-1.,f64::INFINITY,f64::NAN] {
        assert!(g.set_quality(PathQuality { pixel_error:v,compact:true }).is_err());
        assert!(g.prepare(&PathSpace::default(),v).is_err());
    }
    let last=g.prepare(&PathSpace::default(),1.).unwrap();
    assert!(Arc::ptr_eq(first.path().edges(),last.path().edges()));
    let mut s=Sketch::new();
    s.line_to(p(f32::NAN,2.));
    assert!(s.measure().is_err());
    assert!(s.fill(FillRule::EvenOdd).is_err());
}

#[test]
fn scale_budget_and_hysteresis() {
    let mut g=arch().retained_stroke(StrokeOptions::default()).unwrap();
    let space=PathSpace::default();
    let small=g.prepare(&space,1.).unwrap();
    assert_eq!(g.tolerance(),Some(CURVE_TOLERANCE));
    let high=g.prepare(&space,64.).unwrap();
    assert!(g.tolerance().unwrap()*64.<=0.125);
    assert!(small.path().edges().len()<high.path().edges().len());
    let lower=g.prepare(&space,49.).unwrap();
    assert!(Arc::ptr_eq(high.path().edges(),lower.path().edges()));
    g.prepare(&space,2.).unwrap();
    assert_eq!(g.tolerance(),Some(CURVE_TOLERANCE));
    g.clear_cache();
    assert_eq!(g.tolerance(),None);
}

#[test]
fn measure_and_trim_preserve_subpaths_and_closing_edge() {
    let mut s=Sketch::new();
    rect(&mut s,0.,0.,10.,10.);
    s.move_to(p(100.,0.));
    s.line_to(p(130.,0.));
    let m=s.measure().unwrap();
    assert_eq!(m.length(),70.);
    close(m.sample(35.).unwrap().position,[0.,5.]);
    close(m.sample(40.).unwrap().position,[100.,0.]);
    assert_eq!(m.sample(40.).unwrap().contour,1);
    let part=m.trim(35.,50.);
    assert_eq!(part.contours.len(),2);
    assert!(!part.contours[0].closed);
    assert!((part.measure().unwrap().length()-15.).abs()<1e-9);
    assert!(m.trim(0.,40.).contours[0].closed);
    assert!(m.trim(20.,10.).contours.is_empty());
}

#[test]
fn measure_analytic_arcs_and_zero_speed_endpoints() {
    let mut s=Sketch::new();
    s.move_to(p(10.,0.));
    s.arc_to(p(10.,10.),0.,false,true,p(-10.,0.));
    let m=s.measure().unwrap();
    assert!((m.length()-10.*PI).abs()<1e-10);
    let q=m.sample(10.*FRAC_PI_2).unwrap();
    close(q.position,[0.,10.]);
    close(q.tangent,[-1.,0.]);
    assert!((m.trim(1.,7.).measure().unwrap().length()-6.).abs()<1e-8);
    let mut s=Sketch::new();
    s.cubic_to(p(0.,0.),p(0.,0.),p(10.,0.));
    let m=s.measure().unwrap();
    close(m.sample(0.).unwrap().tangent,[1.,0.]);
    close(m.sample(5.).unwrap().position,[5.,0.]);
    assert!((m.trim(2.,8.).measure().unwrap().length()-6.).abs()<1e-7);
    assert!(Sketch::new().measure().unwrap().sample(0.).is_none());
}

fn distance_to_line(p:P,a:P,b:P) -> f64 {
    let d=sub(b,a);
    let t=if dot(d,d)>0. { (dot(sub(p,a),d)/dot(d,d)).clamp(0.,1.) } else {0.};
    let [x,y]=sub(p,add(a,d,t));
    x.hypot(y)
}

#[test]
fn check_flatten_error_against_independent_dense_samples() {
    for i in 0..24 {
        let angle=TAU*f64::from(i)/24.;
        let (s,c)=angle.sin_cos();
        let seg=Seg::Cubic([90.*s,90.*c],[10.-60.*c,80.*s],[30.,0.]);
        let curve=Contour { start:[0.;2],segs:vec![seg],closed:false };
        for compact in [true,false] {
            let pts=curves::flatten(&curve,0.005,compact).unwrap();
            for j in 0..=512 {
                let t=f64::from(j)/512.;
                let u=1.-t;
                let q=[3.*u*u*t*90.*s+3.*u*t*t*(10.-60.*c)+30.*t*t*t,3.*u*u*t*90.*c+3.*u*t*t*80.*s];
                assert!(pts.windows(2).any(|pair| distance_to_line(q,pair[0],pair[1])<0.00500001));
            }
        }
    }
}

// cargo test -p silky_flat --lib geometry_microbench -- --ignored --nocapture
// 只量几何构建，不含光栅化。固定数据和容差，计时用于本机对比，不用时钟做 CI 断言。
#[test]
#[ignore]
fn geometry_microbench() {
    use std::hint::black_box;
    use std::time::Instant;

    // 同精度基线：整段二阶差分上界，按等间隔生成点。
    fn uniform(c:&Contour) -> Vec<P> {
        let a=c.start;
        let Seg::Cubic(b,d,e)=c.segs[0] else { unreachable!() };
        let dd=|p,q,r| {
            let v=sub(sub(r,q),sub(q,p));
            dot(v,v).sqrt()
        };
        let n=((0.75*dd(a,b,d).max(dd(b,d,e))/CURVE_TOLERANCE).sqrt().ceil() as usize).clamp(1,4096);
        let mut out=vec![a];
        for j in 1..=n {
            let t=j as f64/n as f64;
            let blend=|x:P,y:P| add(x,sub(y,x),t);
            let mid=blend(b,d);
            let q=blend(blend(blend(a,b),mid),blend(mid,blend(d,e)));
            if out.last().is_none_or(|v| (v[0]-q[0]).abs()+(v[1]-q[1]).abs()>1e-9) { out.push(q); }
        }
        out
    }

    fn bench(label:&str, n:usize, mut f:impl FnMut(usize)->usize) {
        let mut samples=[0u128;11];
        let mut total=0;
        for sample in &mut samples {
            let start=Instant::now();
            total=(0..n).map(&mut f).sum();
            *sample=start.elapsed().as_nanos();
        }
        samples.sort_unstable();
        eprintln!("{label}: {:.1} ns/op, {:.2} segments",samples[5] as f64/n as f64,total as f64/n as f64);
    }

    let curves:Vec<_>=(0..2048).map(|i| {
        let (s,c)=(2.399963*f64::from(i)).sin_cos();
        let w=8.0*2.0f64.powf(f64::from(i%100)/16.);
        let seg=Seg::Cubic([w*s,w*c],[w*(0.5-c),w*s],[w,0.]);
        Contour { start:[0.;2],segs:vec![seg],closed:false }
    }).collect();
    bench("uniform",curves.len(),|i| black_box(uniform(&curves[i])).len()-1);
    for compact in [false,true] {
        bench(if compact {"compact"} else {"partitioned"},curves.len(),|i|
            black_box(curves::flatten(&curves[i],CURVE_TOLERANCE,compact).unwrap()).len()-1);
    }
    let mut g=arch().retained_fill(FillRule::NonZero).unwrap();
    bench("fresh fill",1024,|_| black_box(arch().fill(FillRule::NonZero).unwrap()).edges.len());
    bench("translation",8192,|i| {
        let t=PathTransform::translation([i as f64,0.]);
        black_box(g.prepare(&PathSpace::new(t),1.).unwrap()).path().edges.len()
    });
    bench("rotation",1024,|i| {
        let t=PathTransform::rotation(i as f64*0.01);
        black_box(g.prepare(&PathSpace::new(t),1.).unwrap()).path().edges.len()
    });
}

#[test]
fn animated_affine_reuses_closed_boundary_including_holes() {
    let mut s=Sketch::new();
    rect(&mut s,-10.,-10.,20.,20.);
    rect(&mut s,-2.,-2.,4.,4.);
    let mut g=s.retained_fill(FillRule::EvenOdd).unwrap();
    let base=g.prepare(&PathSpace::default(),1.).unwrap();
    for i in 0..30 {
        let m=PathTransform::rotation(i as f64*0.1).then(PathTransform::scale(-2.,3.));
        let placed=g.prepare(&PathSpace::new(m),1.).unwrap();
        assert!((area(placed.path())-384.*6.).abs()<0.001);
        assert!(placed.hit([0.,0.]).is_none());
        close(placed.hit(m.map([3.,5.]).unwrap()).unwrap(),[3.,5.]);
    }
    let back=g.prepare(&PathSpace::default(),1.).unwrap();
    assert!(Arc::ptr_eq(base.path().edges(),back.path().edges()));
}

#[test]
fn render_geometry_and_hit_the_same_pixels() {
    use crate::platform::headless::Headless;
    use crate::style::{Skin,block};
    use crate::table::FlatView;
    use crate::ui::Ui;
    use crate::{PaneOptions, Screen, hex_rgb};
    use std::time::Duration;
    use std::cell::RefCell;
    use std::rc::Rc;
    let _guard=crate::check::gpu();
    let snapshot=Rc::new(RefCell::new(None));
    let dest=snapshot.clone();
    let h=Headless::launch(Size::new(Px(64.),Px(64.)),1.,Duration::from_millis(8),move |rt| {
        rt.open(PaneOptions::default(),move |fx| {
            let mut s=Sketch::new();
            rect(&mut s,-20.,-20.,40.,40.);
            rect(&mut s,-4.,-4.,8.,8.);
            let geometry=Rc::new(RefCell::new(s.retained_fill(FillRule::EvenOdd).unwrap()));
            let view=FlatView::new(fx.typesetter(),|_,_|{},move |_:&(),ui:&mut Ui<()>| {
                static ROOT: Skin=block().size(64.,64.);
                let dest=dest.clone();
                let g=geometry.clone();
                ui.draw(&ROOT,0,move |at,pane| {
                    pane.draw_slab(crate::Slab::new(at.bounds).fill(hex_rgb(0x000000)));
                    let m=PathTransform::rotation(0.45).then(PathTransform::translation([32.,32.]));
                    let space=PathSpace::new(m).clipped([-12.,-15.,12.,15.]);
                    let placed=pane.draw_geometry(&mut g.borrow_mut(),&space,hex_rgb(0xffffff)).unwrap();
                    dest.replace(Some(placed));
                });
            });
            ((),Screen::new(view))
        }).unwrap();
    });
    h.run_for(Duration::from_millis(32));
    let (w,_,bytes)=h.screenshot().expect("路径离屏像素");
    let binding=snapshot.borrow();
    let placed=binding.as_ref().unwrap();
    for (x,y,inside) in [(32,32,false),(40,36,true),(46,39,false),(29,41,true)] {
        assert_eq!(placed.hit([x as f64+0.5,y as f64+0.5]).is_some(),inside);
        assert_eq!(bytes[((y*w+x)*4) as usize]>128,inside,"pixel ({x},{y})");
    }
}

// 快速路径必须与原扫描线的覆盖积分一致，尤其是反向闭合、孔洞和水平边。
fn compare_pixels(a: &Path, b: &Path, extent: i32) {
    for y in -extent..extent {
        for x in -extent..extent {
            let coverage = |p: &Path| super::tests::coverage(&p.edges, x as f64, y as f64).abs();
            let diff = (coverage(a) - coverage(b)).abs();
            assert!(diff < 0.00005, "({x},{y}) coverage delta {diff}");
            let at = [x as f64 + 0.37, y as f64 + 0.61];
            assert_eq!(a.contains_point(at), b.contains_point(at), "hit {at:?}");
        }
    }
}

#[test]
fn direct_boundary_matches_scanline_and_rejects_foldbacks() {
    let mut poly = vec![[-6.,0.],[-4.,6.],[1.,2.],[5.,4.],[8.,0.]];
    for _ in 0..2 {
        let fast = retained::simple_boundary(&poly).unwrap();
        for rule in [FillRule::NonZero, FillRule::EvenOdd] {
            let full = Path::from_edges(union_edges(std::slice::from_ref(&poly),rule).into());
            compare_pixels(&fast,&full,10);
        }
        poly.reverse();
    }
    poly.swap(1,2);
    assert!(retained::simple_boundary(&poly).is_none());
    poly.swap(1,2);
    poly[2][1] = -1.;
    assert!(retained::simple_boundary(&poly).is_none());
    // f64 中有序，转成 f32 后顶点重合。
    assert!(retained::simple_boundary(&[[0.,0.],[1.,1.],[1.+1e-10,1.],[2.,0.]]).is_none());
}

#[test]
fn cached_perspective_matches_reprojected_f64_polygons() {
    let mut s = Sketch::new();
    rect(&mut s,-14.,-10.,28.,20.);
    rect(&mut s,-4.,-6.,8.,12.);
    let mut folded = Sketch::new();
    folded.cubic_to(p(20.,18.),p(-20.,18.),p(15.,0.));
    for shape in [s,folded] {
        let mut g = shape.clone().retained_fill(FillRule::EvenOdd).unwrap();
        let polys: Vec<_> = shape.contours.iter().map(|c| curves::flatten(c,CURVE_TOLERANCE,false).unwrap()).collect();
        for angle in [0.12,0.6,1.2,2.1] {
            let t = PathTransform::turn_y(angle,70.).unwrap().then(PathTransform::rotation(0.29));
            let space = PathSpace::new(t);
            assert!(space.can_map_edges([-20.,-20.,20.,20.],CURVE_TOLERANCE,4.));
            let path = g.prepare(&space,1.).unwrap();
            let reference = Path::from_edges(union_edges(&space.project(&polys).unwrap(),FillRule::EvenOdd).into());
            compare_pixels(path.path(),&reference,24);
        }
    }
    let space = PathSpace::new(PathTransform::perspective(1e-10,0.));
    assert!(!space.can_map_edges([1e8,0.,1e8+20.,20.],CURVE_TOLERANCE,1.));
    assert!(!space.clipped([0.,0.,5.,5.]).can_map_edges([0.,0.,20.,20.],CURVE_TOLERANCE,1.));
}

#[test]
fn clip_rejection_and_containment_preserve_caches() {
    let mut g = arch().retained_fill(FillRule::NonZero).unwrap();
    let outside = PathSpace::default().clipped([101.,0.,250.,90.]);
    assert!(g.prepare(&outside,1.).unwrap().path().edges.is_empty());
    assert!(g.tolerance().is_none());
    let base = g.prepare(&PathSpace::default(),1.).unwrap();
    let outer = PathSpace::default().clipped([-100.,-100.,200.,200.]);
    let child = outer.child(PathTransform::translation([9.,6.]));
    let moved = g.prepare(&child,1.).unwrap();
    assert!(Arc::ptr_eq(base.path().edges(),moved.path().edges()));
    let part = child.clipped([1.,1.,20.,20.]);
    let partial = g.prepare(&part,1.).unwrap();
    assert!(partial.hit([59.,20.]).is_none());
    assert!(partial.hit([19.,16.]).is_some());
    let back = g.prepare(&PathSpace::default(),1.).unwrap();
    assert!(Arc::ptr_eq(base.path().edges(),back.path().edges()));
    assert!(g.prepare(&outside,200.).unwrap().path().edges.is_empty());
    assert_eq!(g.tolerance(),Some(CURVE_TOLERANCE));
}

#[test]
fn shallow_compaction_preserves_thin_area() {
    let mut s = Sketch::new();
    s.cubic_to(p(2.,0.001),p(4.,0.003),p(100.,0.));
    let pts = curves::shallow(&s.contours[0],CURVE_TOLERANCE).unwrap();
    assert!(pts.len()>=3 && pts.len()<=17);
    let baseline = s.clone().fill(FillRule::EvenOdd).unwrap();
    let mut g = s.retained_fill(FillRule::EvenOdd).unwrap();
    g.set_quality(PathQuality {compact:true,..Default::default()}).unwrap();
    let compact = g.prepare(&PathSpace::default(),1.).unwrap();
    assert!(area(&baseline)>0.);
    assert!((area(compact.path())/area(&baseline)-1.).abs()<0.01);
    let mut folded = Sketch::new();
    folded.cubic_to(p(90.,0.001),p(2.,0.003),p(100.,0.));
    assert!(curves::shallow(&folded.contours[0],CURVE_TOLERANCE).is_none());
}
