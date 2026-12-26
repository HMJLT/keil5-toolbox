//! 主页、设置页与键盘焦点共用同一组按钮矩形。
use super::*;
use Action::*;
use Kind::*;

impl App {
    pub(super) fn layout(&mut self) {
        self.press=None;
        self.hover=None;
        self.focus=None;
        self.buttons.clear();
        let mut add=|action,label:&str,r,kind,enabled|self.buttons.push(Btn{
            action,label:label.into(),r,kind,enabled,
        });
        if self.page==0 {
            let patched=self.state==patch::FileState::Patched;
            let exists=self.state!=patch::FileState::Missing;
            add(Pick,"更换文件",(429,79,516,110),Link,true);
            add(if exists{Apply}else{Pick}, if !exists{"选择程序"}else if patched{"重新汉化"}else{"开始汉化"},(44,170,273,213),Primary,true);
            add(Revert,"还原英文原版",(285,170,516,213),Normal,patched);
            add(if self.dpi_on{DpiOff}else{DpiOn},"",(24,243,536,300),Switch,exists);
            add(McpServer,if self.server.is_some(){"停止服务"}else{"启动服务"},(415,320,536,358),Normal,true);
            add(McpCopy,"复制 stdio 配置",(24,382,273,422),Normal,true);
            add(McpHelp,"查看接入说明",(285,382,536,422),Normal,true);
            add(Settings,"设置",(357,12,425,46),Link,true);
        }else{
            add(Back,"‹  返回",(18,12,90,46),Link,true);
            for (i,a) in [ToggleAutostart,ToggleMinimize,ToggleMcp,ToggleTelemetry].into_iter().enumerate(){
                let y=[68,119,170,286][i];
                add(a,"",(24,y,536,y+50),Switch,true);
            }
            add(EditPort,"",(143,229,536,269),Field,true);
            add(EditEndpoint,"",(143,344,536,384),Field,true);
            add(SaveCfg,"保存设置",(24,414,199,456),Primary,true);
            add(ResetCfg,"恢复默认",(211,414,360,456),Normal,true);
            add(OpenCfg,"打开配置目录",(372,414,536,456),Normal,true);

        }
        add(Minimize,"−",(443,12,485,46),Link,true);
        add(Close,"×",(491,12,536,46),Link,true);if self.page==1{self.buttons.swap(4,5);}
    }
}

pub(super) unsafe fn paint(hwnd:Hwnd, hdc:Hdc, app:&App){
    let mut rect=std::mem::zeroed();
    GetClientRect(hwnd,&mut rect);
    let (w,h)=(rect.right,rect.bottom);
    if w<=0||h<=0 {return;}
    let mem=CreateCompatibleDC(hdc);
    let bmp=CreateCompatibleBitmap(hdc,w,h);
    let old=SelectObject(mem,bmp);
    frame(mem,app,w,h);
    BitBlt(hdc,0,0,w,h,mem,0,0,SRCCOPY);
    SelectObject(mem,old);
    DeleteObject(bmp);
    DeleteDC(mem);
}

unsafe fn frame(dc:Hdc, a:&App,w:i32,h:i32){
    let s=|x|a.scale(x);
    let brush=CreateSolidBrush(C_BG);
    FillRect(dc,&Rect{left:0,top:0,right:w,bottom:h},brush);
    DeleteObject(brush);
    let rect=|x,y,r,b,rad,c|fill_round(dc,s(x),s(y),s(r),s(b),s(rad),c);
    let text=|t:&str,x,y,r,b,f,c,align|draw_text(dc,t,(s(x),s(y),s(r),s(b)),c,f,
        align|DT_VCENTER|DT_SINGLELINE|DT_NOPREFIX|DT_END_ELLIPSIS);
    let rule=|y|line(dc,s(24),s(y),s(536),s(y),C_LINE);
    let title=|t:&str,x,y,r|text(t,x,y,r,y+24,a.f_title,C_TEXT,DT_LEFT);
    let note=|t:&str,x,y,r|text(t,x,y,r,y+20,a.f_small,C_SUB,DT_LEFT);
    let switch=|x,y,on,hover|{
        let color=match(on,hover){
            (true,true)=>rgb(0x9fe4ff),
            (true,false)=>C_ACCENT,
            (false,true)=>rgb(0x62788f),
            _=>rgb(0x435368)
        };
        rect(x,y,x+42,y+23,12,color);
        dot(dc,s(x+if on {30}else{12}),s(y+12),s(8),if on {C_BG}else{C_TEXT});
    };
    let status=|y|{
        let (v,c)=match a.server.as_ref(){
            Some(server)=>(format!("127.0.0.1:{}/mcp",server.port()),C_OK),
            None=>("HTTP 未启动".into(),C_SUB)
        };
        text(&v,218,y,423,y+26,a.f_small,c,DT_RIGHT);
    };
    rule(57);
    if a.page==0 {
        // 以芯片引脚和字母 K 组成的标志。
        for x in [32,39,46] {rect(x,12,x+2,46,1,C_ACCENT);}
        for y in [21,28,35] {rect(23,y,57,y+2,1,C_ACCENT);}
        rect(26,15,54,43,5,C_ACCENT);
        text("K",26,14,54,43,a.f_status,C_BG,DT_CENTER);
        title(&a.title,68,17,192);
        text(crate::VERSION,195,14,316,44,a.f_small,C_SUB,DT_LEFT);
        rect(24,73,536,232,13,C_CARD);
        note(&a.target.display().to_string(),44,85,418);
        let (head,desc,c)=match a.state{
            patch::FileState::Missing=>("选择要汉化的程序","请指定 UV4.exe，或将文件拖到窗口。",C_WARN),
            patch::FileState::Patched if a.outdated=>("可更新译文","重新汉化会根据原版备份生成最新界面。",C_WARN),
            patch::FileState::Patched=>("已汉化","可从同目录的原版备份还原。",C_OK),
            patch::FileState::Original=>("英文原版","已保留原版备份，可以再次汉化。",C_ACCENT),
            patch::FileState::NoBackup=>("尚未备份","首次汉化将备份原文件，并保存 SHA-256 摘要。",C_ACCENT),
        };
        dot(dc,s(50),s(123),s(5),c);
        text(head,66,105,412,140,a.f_status,C_TEXT,DT_LEFT);
        if a.running{text("程序运行中",400,108,516,136,a.f_small,C_WARN,DT_RIGHT);}
        note(desc,44,138,516);
        title("高 DPI 兼容",26,248,471);
        note(if a.dpi_on{"已开启，重启 µVision 后按 100% 比例显示。"}else{"高缩放下出现菜单残影时可开启，重启 µVision 生效。"},26,274,471);
        rule(306);
        title("MCP 本机服务",26,316,405);
        if let Some(server)=a.server.as_ref(){
            text(&format!("http://127.0.0.1:{}/mcp",server.port()),26,342,410,364,a.f_body,C_OK,DT_LEFT);
        } else {note("HTTP 未启动。使用 stdio 的客户端无需开启。",26,342,412);}
        rule(443);
    }else{
        title("设置",108,17,212);
        status(17);
        for (y,label,help) in [
            (68,"登录时启动","登录 Windows 后自动打开工具箱"),
            (119,"关闭时最小化","关闭按钮将窗口收至任务栏。Shift + 关闭可退出。"),
            (170,"随工具箱启动 MCP 服务","仅监听本机回环地址，允许本机客户端调用工具"),
            (286,"匿名使用统计","默认开启，仅向自填地址发送汉化计数与版本；地址留空则不上报"),
        ]{title(label,25,y,466);note(help,25,y+23,478);}
        text("MCP 端口",25,229,136,269,a.f_body,C_SUB,DT_LEFT);
        text("统计地址",25,344,136,384,a.f_body,C_SUB,DT_LEFT);
        rule(278);
        note(&format!("配置文件  {}",a.cfg_path.display()),25,388,536);
    }
    for btn in &a.buttons {
        let (l,t,r,b)=btn.r;
        let hovered=a.hover==Some(btn.action);
        let pressed=hovered && a.press==Some(btn.action);
        let selected=a.focus==Some(btn.action)||a.edit==Some(btn.action);
        if selected && btn.kind!=Switch {
            rect(l-2,t-2,r+2,b+2,9,C_ACCENT);
            rect(l,t,r,b,7,C_BG);
        }
        match btn.kind{
            Switch=>{
                let on=match btn.action{
                    ToggleAutostart=>a.pending.autostart,
                    ToggleMinimize=>a.pending.minimize_to_tray,
                    ToggleMcp=>a.pending.mcp_enabled,
                    ToggleTelemetry=>a.pending.telemetry_enabled,
                    _=>a.dpi_on,
                };
                if selected{rect(r-51,(b+t)/2-17,r+2,(b+t)/2+17,14,C_ACCENT);rect(r-49,(b+t)/2-15,r,(b+t)/2+15,13,C_BG);} switch(r-45,(b+t)/2-12,on,hovered);
            }
            Field=>{
                let editing=a.edit==Some(btn.action);
                rect(l,t,r,b,7,if editing && a.select_all{rgb(0x234764)}else{C_CARD});
                let port=btn.action==EditPort;
                let label=if editing{
                    format!("{}{}",a.edit_buf,if a.select_all{""}else{"▏"})
                }else if port {format!("127.0.0.1 : {}", a.pending.mcp_port)}
                else if a.pending.telemetry_endpoint.is_empty(){"可选，填写 HTTPS 接收地址".into()}
                else{a.pending.telemetry_endpoint.clone()};
                text(&label,l+12,t,r-10,b,a.f_body,if port||editing{C_TEXT}else{C_SUB},DT_LEFT);
            }
            _=>{
                let main=btn.kind==Primary;
                let link=btn.kind==Link;
                let bg=if !btn.enabled {rgb(0x22303e)}
                    else if main {if pressed{rgb(0x54afe3)}else if hovered{rgb(0xa2e1ff)}else{C_ACCENT}}
                    else if pressed{C_FIELD}else if hovered{if btn.action==Close{rgb(0x923c48)}else{rgb(0x364b60)}}
                    else{C_BTN};
                if !link||hovered {rect(l,t,r,b,8,bg);}
                let fg=if !btn.enabled {rgb(0x8495a6)}else if main{C_BG}
                    else if link && !hovered{C_ACCENT}else{C_TEXT};
                let font=if matches!(btn.action,Minimize|Close){a.f_status}
                    else if main {a.f_title}else{a.f_body};
                text(&btn.label,l,t,r,b,font,fg,DT_CENTER);
            }
        }
    }
    let color=match a.msg_kind{1=>C_OK,2=>C_WARN,3=>C_ERR,_=>C_SUB};
    let y=if a.page==0{457}else{468};
    let tip=if a.page==1{"保存后生效。返回会放弃未保存的修改。"}
        else if a.running{"请先关闭目标程序再汉化或还原。原有快捷方式仍可使用。"}
        else{"建议先在副本上试用。可按 Tab 选择操作，按 Enter 确认。"};
    draw_text(dc,if a.msg.is_empty(){tip}else{&a.msg},(s(25),s(y),s(535),s(520)),
        if a.msg.is_empty(){C_SUB}else{color},a.f_small,DT_LEFT|DT_WORDBREAK|DT_NOPREFIX|DT_END_ELLIPSIS);
}



#[cfg(test)]
mod tests;
