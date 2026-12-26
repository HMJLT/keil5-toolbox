use super::*;

fn example() -> App {
    let target=PathBuf::from(crate::DEFAULT_TARGET);
    App {
        title: product_title(&target), target, d:dict::Dict::parse(""),
        state:patch::FileState::Patched, dpi_on:false, running:false, outdated:false,
        msg:String::new(), msg_kind:0, hover:None, press:None, buttons:Vec::new(),
        dpi:144, page:0, cfg:Default::default(),
        cfg_path:PathBuf::from(r"C:\ProgramData\Keil5Toolbox\config.json"),
        edit:None, edit_buf:String::new(), server:None, pending:Default::default(),
        focus:None, select_all:false, reset:false, f_title:0,f_status:0,f_small:0,f_body:0,
    }
}

#[test]
fn keyboard_and_mouse_reach_the_same_controls() {
    let mut a=example();
    for page in [0,1] {
        a.page=page;
        for dpi in [96,120,144,192] {
            a.dpi=dpi;
            a.layout();
            for i in 0..a.buttons.len(){
                let (x,y,r,b)=a.buttons[i].r;
                assert!(x>=0 && y>=0 && x<r && y<b && r<=W && b<=H);
                let pos=a.scale((x+r)/2) | (a.scale((y+b)/2)<<16);
                let (mx,my)=a.mouse(pos as isize);
                a.focus_next(false);
                assert_eq!(a.hit(mx,my),Some(a.buttons[i].action));
                assert_eq!(a.focus,Some(a.buttons[i].action));
            }
        }
    }
}

#[test]
fn failure_to_rebind_keeps_existing_service_and_settings(){
    let mut app=example();
    let old=crate::httpsrv::start(0).unwrap();
    app.cfg.mcp_port=old.port();
    app.cfg.mcp_enabled=true;
    app.pending=app.cfg.clone();
    let old_port=old.port();
    app.server=Some(old);
    let busy=std::net::TcpListener::bind(("127.0.0.1",0)).unwrap();
    app.pending.mcp_port=busy.local_addr().unwrap().port();
    assert!(save_settings(&mut app).is_err());
    assert_eq!(app.cfg.mcp_port,old_port);
    assert!(app.server.as_ref().unwrap().is_running());
}

#[test]
fn bad_port_keeps_field_active_for_correction(){
    let mut app=example();
    app.edit=Some(EditPort);
    app.insert("65536");
    assert!(!commit_edit(&mut app));
    assert_eq!(app.edit,Some(EditPort));
    app.insert("9090");
    assert!(commit_edit(&mut app));
    assert_eq!(app.pending.mcp_port,9090);
    assert_eq!(app.cfg.mcp_port,config::DEFAULT_PORT);
}

// Reproducible documentation figures using the same drawing code as WM_PAINT.
// DIB memory is local to the process and contains only the example data above.
#[test]
#[ignore = "set KEIL_PREVIEW_DIR to a writable directory to export 32-bit BMPs"]
fn render_docs(){
    #[link(name="gdi32")]
    extern "system" {
        fn CreateDIBSection(hdc:Hdc,info:*const u32,usage:u32,bits:*mut *mut u8,section:isize,offset:u32)->isize;
        fn GdiFlush()->i32;
    }
    let dir=PathBuf::from(std::env::var_os("KEIL_PREVIEW_DIR").unwrap());
    let mut a=example();
    let w=a.scale(W);
    unsafe {
        rebuild_fonts(&mut a);
        let dc=CreateCompatibleDC(0);
        for (page,name) in [(0,"screenshot.bmp"),(1,"settings.bmp")] {
            let h=a.scale(if page==0{H}else{H_SET});
            let bytes=(w*h*4) as u32;
            let info=[40,w as u32,h as u32,0x0020_0001,0,bytes,0,0,0,0];
            let mut pixels=std::ptr::null_mut();
            let dib=CreateDIBSection(dc,info.as_ptr(),0,&mut pixels,0,0);
            assert_ne!(dib,0);
            let old=SelectObject(dc,dib);
            a.page=page;
            a.layout();
            frame(dc,&a,w,h);
            GdiFlush();
            let mut buf=b"BM".to_vec();
            for v in [54+bytes,0,54].into_iter().chain(info) {
                buf.extend(v.to_le_bytes());
            }
            buf.extend_from_slice(std::slice::from_raw_parts(pixels,bytes as usize));
            std::fs::write(dir.join(name),buf).unwrap();
            SelectObject(dc,old);
            DeleteObject(dib);
        }
        DeleteDC(dc);
        for f in [a.f_title,a.f_status,a.f_body,a.f_small]{DeleteObject(f);}
    }
}

