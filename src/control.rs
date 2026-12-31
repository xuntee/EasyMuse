// Computer control: screenshot + mouse + keyboard (Windows).
//
// Every endpoint here requires the "control" token scope (rank 4, above
// exec). Screenshot/input is never granted implicitly: existing exec
// tokens keep exec only until the user promotes them one more step in
// Settings. Linux returns 501 for now (X11/Wayland capture differs per
// desktop; not faked).
//
// Coordinates are absolute physical pixels over the whole virtual
// screen (all monitors), origin at the virtual screen's top-left,
// which may be negative. GET /screen reports the bounds; screenshot
// responses carry the same bounds in X-Screen-* headers so a point
// picked on the image maps 1:1 to a mouse coordinate (when the image
// was not downscaled with max_width).

use std::sync::Mutex;

static INPUT_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug)]
pub struct ScreenInfo {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub cursor_x: i32,
    pub cursor_y: i32,
}

impl ScreenInfo {
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "x": self.x, "y": self.y,
            "width": self.width, "height": self.height,
            "cursor": {"x": self.cursor_x, "y": self.cursor_y},
        })
    }
    fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }
}

/// Encode RGBA8 pixels as PNG. Cross-platform so it is unit-testable
/// on Linux even though capture itself is Windows-only.
pub fn encode_png(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
    if rgba.len() != (width as usize) * (height as usize) * 4 {
        return Err("pixel buffer size mismatch".into());
    }
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, width, height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut w = enc.write_header().map_err(|e| e.to_string())?;
        w.write_image_data(rgba).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

/// Nearest-neighbour downscale to at most max_width (no-op if smaller).
fn downscale(rgba: Vec<u8>, w: u32, h: u32, max_width: Option<u32>) -> (Vec<u8>, u32, u32) {
    let Some(mw) = max_width.filter(|&mw| mw >= 16 && mw < w) else {
        return (rgba, w, h);
    };
    let nh = ((h as u64 * mw as u64) / w as u64).max(1) as u32;
    let mut out = vec![0u8; (mw as usize) * (nh as usize) * 4];
    for y in 0..nh {
        let sy = (y as u64 * h as u64 / nh as u64) as usize;
        for x in 0..mw {
            let sx = (x as u64 * w as u64 / mw as u64) as usize;
            let s = (sy * w as usize + sx) * 4;
            let d = (y as usize * mw as usize + x as usize) * 4;
            out[d..d + 4].copy_from_slice(&rgba[s..s + 4]);
        }
    }
    (out, mw, nh)
}

#[cfg(not(windows))]
mod imp {
    use super::ScreenInfo;
    const MSG: &str =
        "computer control (screenshot/mouse/keyboard) is Windows-only in this version";
    pub fn screen_info() -> Result<ScreenInfo, String> { Err(MSG.into()) }
    pub fn capture_rgba() -> Result<(Vec<u8>, ScreenInfo), String> { Err(MSG.into()) }
    pub fn mouse(_v: &serde_json::Value) -> Result<serde_json::Value, String> {
        Err(MSG.into())
    }
    pub fn keyboard(_v: &serde_json::Value) -> Result<serde_json::Value, String> {
        Err(MSG.into())
    }
}

pub fn screen_info() -> Result<ScreenInfo, String> {
    imp::screen_info()
}

/// Returns (png, screen, image_width, image_height).
pub fn screenshot_png(
    max_width: Option<u32>,
) -> Result<(Vec<u8>, ScreenInfo, u32, u32), String> {
    let (rgba, info) = imp::capture_rgba()?;
    let (rgba, w, h) = downscale(rgba, info.width as u32, info.height as u32, max_width);
    Ok((encode_png(&rgba, w, h)?, info, w, h))
}

pub fn mouse(v: &serde_json::Value) -> Result<serde_json::Value, String> {
    let _g = INPUT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    imp::mouse(v)
}

pub fn keyboard(v: &serde_json::Value) -> Result<serde_json::Value, String> {
    let _g = INPUT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    imp::keyboard(v)
}

#[cfg(windows)]
mod imp {
    use super::ScreenInfo;
    use std::ffi::c_void;

    type Hdc = *mut c_void;
    type Hbitmap = *mut c_void;
    type Hgdiobj = *mut c_void;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Point { x: i32, y: i32 }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct BitmapInfoHeader {
        size: u32, width: i32, height: i32, planes: u16, bit_count: u16,
        compression: u32, size_image: u32, x_pels: i32, y_pels: i32,
        clr_used: u32, clr_important: u32,
    }
    #[repr(C)]
    struct BitmapInfo { header: BitmapInfoHeader, colors: [u32; 1] }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct MouseInput {
        dx: i32, dy: i32, mouse_data: u32, flags: u32, time: u32,
        extra: usize,
    }
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct KeybdInput {
        vk: u16, scan: u16, flags: u32, time: u32, extra: usize,
    }
    #[repr(C)]
    union InputUnion { mouse: MouseInput, key: KeybdInput }
    #[repr(C)]
    struct Input { kind: u32, u: InputUnion }

    #[link(name = "user32")]
    extern "system" {
        fn GetSystemMetrics(index: i32) -> i32;
        fn GetCursorPos(p: *mut Point) -> i32;
        fn GetDC(hwnd: *mut c_void) -> Hdc;
        fn ReleaseDC(hwnd: *mut c_void, dc: Hdc) -> i32;
        fn SendInput(n: u32, inputs: *const Input, size: i32) -> u32;
        fn SetThreadDpiAwarenessContext(ctx: isize) -> isize;
    }
    #[link(name = "gdi32")]
    extern "system" {
        fn CreateCompatibleDC(dc: Hdc) -> Hdc;
        fn CreateCompatibleBitmap(dc: Hdc, w: i32, h: i32) -> Hbitmap;
        fn SelectObject(dc: Hdc, obj: Hgdiobj) -> Hgdiobj;
        fn BitBlt(dst: Hdc, x: i32, y: i32, w: i32, h: i32,
                  src: Hdc, sx: i32, sy: i32, rop: u32) -> i32;
        fn GetDIBits(dc: Hdc, bmp: Hbitmap, start: u32, lines: u32,
                     bits: *mut c_void, info: *mut BitmapInfo, usage: u32) -> i32;
        fn DeleteObject(obj: Hgdiobj) -> i32;
        fn DeleteDC(dc: Hdc) -> i32;
    }

    const SM_XVIRTUALSCREEN: i32 = 76;
    const SM_YVIRTUALSCREEN: i32 = 77;
    const SM_CXVIRTUALSCREEN: i32 = 78;
    const SM_CYVIRTUALSCREEN: i32 = 79;
    // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2: physical pixels in
    // this thread regardless of the GUI's DPI awareness, so screenshot
    // pixels and mouse coordinates agree on scaled displays.
    const DPI_PER_MONITOR_V2: isize = -4;

    struct DpiGuard(isize);
    impl DpiGuard {
        fn new() -> Self {
            DpiGuard(unsafe { SetThreadDpiAwarenessContext(DPI_PER_MONITOR_V2) })
        }
    }
    impl Drop for DpiGuard {
        fn drop(&mut self) {
            if self.0 != 0 {
                unsafe { SetThreadDpiAwarenessContext(self.0) };
            }
        }
    }

    pub fn screen_info() -> Result<ScreenInfo, String> {
        let _dpi = DpiGuard::new();
        unsafe {
            let mut p = Point::default();
            GetCursorPos(&mut p);
            let info = ScreenInfo {
                x: GetSystemMetrics(SM_XVIRTUALSCREEN),
                y: GetSystemMetrics(SM_YVIRTUALSCREEN),
                width: GetSystemMetrics(SM_CXVIRTUALSCREEN),
                height: GetSystemMetrics(SM_CYVIRTUALSCREEN),
                cursor_x: p.x,
                cursor_y: p.y,
            };
            if info.width <= 0 || info.height <= 0 {
                return Err("no display".into());
            }
            Ok(info)
        }
    }

    pub fn capture_rgba() -> Result<(Vec<u8>, ScreenInfo), String> {
        let _dpi = DpiGuard::new();
        let info = screen_info()?;
        let (w, h) = (info.width, info.height);
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            if screen.is_null() { return Err("GetDC failed".into()); }
            let mem = CreateCompatibleDC(screen);
            let bmp = CreateCompatibleBitmap(screen, w, h);
            if mem.is_null() || bmp.is_null() {
                if !bmp.is_null() { DeleteObject(bmp); }
                if !mem.is_null() { DeleteDC(mem); }
                ReleaseDC(std::ptr::null_mut(), screen);
                return Err("create bitmap failed".into());
            }
            let old = SelectObject(mem, bmp);
            // SRCCOPY | CAPTUREBLT (include layered windows)
            let ok = BitBlt(mem, 0, 0, w, h, screen, info.x, info.y,
                            0x00CC_0020 | 0x4000_0000);
            let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
            let mut bi = BitmapInfo {
                header: BitmapInfoHeader {
                    size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                    width: w,
                    height: -h, // top-down
                    planes: 1,
                    bit_count: 32,
                    ..Default::default()
                },
                colors: [0],
            };
            let lines = if ok != 0 {
                GetDIBits(mem, bmp, 0, h as u32,
                          rgba.as_mut_ptr() as *mut c_void, &mut bi, 0)
            } else { 0 };
            SelectObject(mem, old);
            DeleteObject(bmp);
            DeleteDC(mem);
            ReleaseDC(std::ptr::null_mut(), screen);
            if lines == 0 {
                return Err("screen capture failed (locked desktop?)".into());
            }
            // BGRA -> RGBA, force opaque
            for px in rgba.chunks_exact_mut(4) {
                px.swap(0, 2);
                px[3] = 255;
            }
            Ok((rgba, info))
        }
    }

    fn send(inputs: &[Input]) -> Result<(), String> {
        let sent = unsafe {
            SendInput(inputs.len() as u32, inputs.as_ptr(),
                      std::mem::size_of::<Input>() as i32)
        };
        if sent as usize == inputs.len() {
            Ok(())
        } else {
            Err(format!("SendInput sent {sent}/{} (UIPI blocked?)",
                        inputs.len()))
        }
    }

    const MOUSE_MOVE: u32 = 0x0001;
    const MOUSE_LEFT_DOWN: u32 = 0x0002;
    const MOUSE_LEFT_UP: u32 = 0x0004;
    const MOUSE_RIGHT_DOWN: u32 = 0x0008;
    const MOUSE_RIGHT_UP: u32 = 0x0010;
    const MOUSE_MID_DOWN: u32 = 0x0020;
    const MOUSE_MID_UP: u32 = 0x0040;
    const MOUSE_WHEEL: u32 = 0x0800;
    const MOUSE_HWHEEL: u32 = 0x1000;
    const MOUSE_ABSOLUTE: u32 = 0x8000;
    const MOUSE_VIRTUALDESK: u32 = 0x4000;

    fn mouse_input(dx: i32, dy: i32, data: u32, flags: u32) -> Input {
        Input { kind: 0, u: InputUnion { mouse: MouseInput {
            dx, dy, mouse_data: data, flags, time: 0, extra: 0 } } }
    }

    fn move_to(info: &ScreenInfo, x: i32, y: i32) -> Result<(), String> {
        let nx = ((x - info.x) as i64 * 65535
            / (info.width as i64 - 1).max(1)) as i32;
        let ny = ((y - info.y) as i64 * 65535
            / (info.height as i64 - 1).max(1)) as i32;
        send(&[mouse_input(nx, ny, 0,
            MOUSE_MOVE | MOUSE_ABSOLUTE | MOUSE_VIRTUALDESK)])
    }

    fn button_flags(button: &str) -> Result<(u32, u32), String> {
        match button {
            "left" | "" => Ok((MOUSE_LEFT_DOWN, MOUSE_LEFT_UP)),
            "right" => Ok((MOUSE_RIGHT_DOWN, MOUSE_RIGHT_UP)),
            "middle" => Ok((MOUSE_MID_DOWN, MOUSE_MID_UP)),
            other => Err(format!("unknown button: {other}")),
        }
    }

    fn xy(v: &serde_json::Value, info: &ScreenInfo) -> Result<(i32, i32), String> {
        let x = v["x"].as_i64().ok_or("x required")? as i32;
        let y = v["y"].as_i64().ok_or("y required")? as i32;
        if !info.contains(x, y) {
            return Err(format!(
                "({x},{y}) outside virtual screen {}x{} at ({},{})",
                info.width, info.height, info.x, info.y));
        }
        Ok((x, y))
    }

    pub fn mouse(v: &serde_json::Value) -> Result<serde_json::Value, String> {
        let _dpi = DpiGuard::new();
        let info = screen_info()?;
        let action = v["action"].as_str().unwrap_or("click");
        let (down, up) = button_flags(v["button"].as_str().unwrap_or("left"))?;
        match action {
            "move" => {
                let (x, y) = xy(v, &info)?;
                move_to(&info, x, y)?;
            }
            "click" | "double_click" | "down" | "up" => {
                if v.get("x").is_some() || v.get("y").is_some() {
                    let (x, y) = xy(v, &info)?;
                    move_to(&info, x, y)?;
                    std::thread::sleep(std::time::Duration::from_millis(30));
                }
                match action {
                    "down" => send(&[mouse_input(0, 0, 0, down)])?,
                    "up" => send(&[mouse_input(0, 0, 0, up)])?,
                    "click" => {
                        send(&[mouse_input(0, 0, 0, down)])?;
                        std::thread::sleep(std::time::Duration::from_millis(40));
                        send(&[mouse_input(0, 0, 0, up)])?;
                    }
                    _ => {
                        for _ in 0..2 {
                            send(&[mouse_input(0, 0, 0, down)])?;
                            std::thread::sleep(std::time::Duration::from_millis(40));
                            send(&[mouse_input(0, 0, 0, up)])?;
                            std::thread::sleep(std::time::Duration::from_millis(80));
                        }
                    }
                }
            }
            "drag" => {
                let (x, y) = xy(v, &info)?;
                let tx = v["to_x"].as_i64().ok_or("to_x required")? as i32;
                let ty = v["to_y"].as_i64().ok_or("to_y required")? as i32;
                if !info.contains(tx, ty) {
                    return Err("drag target outside virtual screen".into());
                }
                move_to(&info, x, y)?;
                std::thread::sleep(std::time::Duration::from_millis(50));
                send(&[mouse_input(0, 0, 0, down)])?;
                let steps = 20;
                for i in 1..=steps {
                    let cx = x + (tx - x) * i / steps;
                    let cy = y + (ty - y) * i / steps;
                    move_to(&info, cx, cy)?;
                    std::thread::sleep(std::time::Duration::from_millis(15));
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
                send(&[mouse_input(0, 0, 0, up)])?;
            }
            "scroll" => {
                if v.get("x").is_some() || v.get("y").is_some() {
                    let (x, y) = xy(v, &info)?;
                    move_to(&info, x, y)?;
                }
                // delta in wheel notches (120 units each); positive = up
                let dy = v["delta_y"].as_i64().unwrap_or(0).clamp(-50, 50) as i32;
                let dx = v["delta_x"].as_i64().unwrap_or(0).clamp(-50, 50) as i32;
                if dy != 0 {
                    send(&[mouse_input(0, 0, (dy * 120) as u32, MOUSE_WHEEL)])?;
                }
                if dx != 0 {
                    send(&[mouse_input(0, 0, (dx * 120) as u32, MOUSE_HWHEEL)])?;
                }
                if dy == 0 && dx == 0 {
                    return Err("delta_y or delta_x required".into());
                }
            }
            other => return Err(format!("unknown mouse action: {other}")),
        }
        let after = screen_info()?;
        Ok(serde_json::json!({"ok": true, "action": action,
            "cursor": {"x": after.cursor_x, "y": after.cursor_y}}))
    }

    const KEY_UP: u32 = 0x0002;
    const KEY_UNICODE: u32 = 0x0004;
    const KEY_EXTENDED: u32 = 0x0001;

    fn key_input(vk: u16, scan: u16, flags: u32) -> Input {
        Input { kind: 1, u: InputUnion { key: KeybdInput {
            vk, scan, flags, time: 0, extra: 0 } } }
    }

    fn vk_for(name: &str) -> Result<(u16, bool), String> {
        // (virtual-key code, extended-key flag)
        let n = name.trim().to_ascii_lowercase();
        let vk = match n.as_str() {
            "enter" | "return" => 0x0D,
            "esc" | "escape" => 0x1B,
            "tab" => 0x09,
            "space" => 0x20,
            "backspace" => 0x08,
            "delete" | "del" => 0x2E,
            "insert" | "ins" => 0x2D,
            "home" => 0x24,
            "end" => 0x23,
            "pageup" | "pgup" => 0x21,
            "pagedown" | "pgdn" => 0x22,
            "left" => 0x25,
            "up" => 0x26,
            "right" => 0x27,
            "down" => 0x28,
            "ctrl" | "control" => 0x11,
            "alt" => 0x12,
            "shift" => 0x10,
            "win" | "meta" | "super" | "cmd" => 0x5B,
            "capslock" => 0x14,
            "numlock" => 0x90,
            "scrolllock" => 0x91,
            "printscreen" => 0x2C,
            "pause" => 0x13,
            "minus" | "-" => 0xBD,
            "equal" | "=" => 0xBB,
            "comma" | "," => 0xBC,
            "period" | "." => 0xBE,
            "slash" | "/" => 0xBF,
            "backslash" | "\\" => 0xDC,
            "semicolon" | ";" => 0xBA,
            "quote" | "'" => 0xDE,
            "lbracket" | "[" => 0xDB,
            "rbracket" | "]" => 0xDD,
            "backquote" | "`" => 0xC0,
            _ => {
                if n.len() == 1 {
                    let c = n.chars().next().unwrap();
                    if c.is_ascii_alphanumeric() {
                        return Ok((c.to_ascii_uppercase() as u16, false));
                    }
                }
                if let Some(rest) = n.strip_prefix('f') {
                    if let Ok(num) = rest.parse::<u16>() {
                        if (1..=24).contains(&num) {
                            return Ok((0x70 + num - 1, false));
                        }
                    }
                }
                return Err(format!("unknown key: {name}"));
            }
        };
        let extended = matches!(n.as_str(),
            "delete" | "del" | "insert" | "ins" | "home" | "end"
            | "pageup" | "pgup" | "pagedown" | "pgdn"
            | "left" | "up" | "right" | "down"
            | "win" | "meta" | "super" | "cmd" | "printscreen");
        Ok((vk, extended))
    }

    fn press_key(name: &str, down: bool) -> Result<(), String> {
        let (vk, ext) = vk_for(name)?;
        let mut flags = if down { 0 } else { KEY_UP };
        if ext { flags |= KEY_EXTENDED; }
        send(&[key_input(vk, 0, flags)])
    }

    fn type_text(text: &str) -> Result<(), String> {
        if text.chars().count() > 10_000 {
            return Err("text too long (max 10000 chars)".into());
        }
        // Batch unicode key events; newline/tab go through real keys
        // so Enter/Tab semantics hold in dialogs and terminals.
        let mut batch: Vec<Input> = Vec::new();
        let mut flush = |batch: &mut Vec<Input>| -> Result<(), String> {
            if batch.is_empty() { return Ok(()); }
            let r = send(batch);
            batch.clear();
            r
        };
        for ch in text.chars() {
            match ch {
                '\n' | '\r' => {
                    flush(&mut batch)?;
                    if ch == '\n' {
                        press_key("enter", true)?;
                        press_key("enter", false)?;
                    }
                }
                '\t' => {
                    flush(&mut batch)?;
                    press_key("tab", true)?;
                    press_key("tab", false)?;
                }
                _ => {
                    let mut buf = [0u16; 2];
                    for unit in ch.encode_utf16(&mut buf) {
                        batch.push(key_input(0, *unit, KEY_UNICODE));
                        batch.push(key_input(0, *unit, KEY_UNICODE | KEY_UP));
                    }
                    if batch.len() >= 200 { flush(&mut batch)?; }
                }
            }
        }
        flush(&mut batch)
    }

    pub fn keyboard(v: &serde_json::Value) -> Result<serde_json::Value, String> {
        let action = v["action"].as_str().unwrap_or("type");
        match action {
            "type" => {
                let text = v["text"].as_str().ok_or("text required")?;
                type_text(text)?;
                Ok(serde_json::json!({"ok": true, "action": action,
                    "chars": text.chars().count()}))
            }
            "key" | "hotkey" => {
                // {"keys":["ctrl","shift","s"]} or {"key":"enter",
                //  "modifiers":["ctrl"]}
                let mut keys: Vec<String> = Vec::new();
                if let Some(arr) = v["keys"].as_array() {
                    for k in arr {
                        keys.push(k.as_str().ok_or("keys must be strings")?
                            .to_string());
                    }
                }
                if let Some(mods) = v["modifiers"].as_array() {
                    for m in mods {
                        keys.push(m.as_str().ok_or("modifiers must be strings")?
                            .to_string());
                    }
                }
                if let Some(k) = v["key"].as_str() {
                    keys.push(k.to_string());
                }
                if keys.is_empty() || keys.len() > 8 {
                    return Err("key or keys[1..8] required".into());
                }
                // Validate all before pressing any, so a typo cannot
                // leave a modifier stuck down.
                for k in &keys { vk_for(k)?; }
                let (last, mods) = keys.split_last().unwrap();
                let mut pressed: Vec<&String> = Vec::new();
                let mut result: Result<(), String> = Ok(());
                for m in mods {
                    match press_key(m, true) {
                        Ok(()) => pressed.push(m),
                        Err(e) => { result = Err(e); break; }
                    }
                }
                if result.is_ok() {
                    result = press_key(last, true)
                        .and_then(|()| press_key(last, false));
                }
                for m in pressed.iter().rev() {
                    let _ = press_key(m, false);
                }
                result?;
                Ok(serde_json::json!({"ok": true, "action": action,
                    "keys": keys}))
            }
            other => Err(format!("unknown keyboard action: {other}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_encode_roundtrip_header() {
        let rgba = vec![255u8, 0, 0, 255, 0, 255, 0, 255];
        let png = encode_png(&rgba, 2, 1).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert!(encode_png(&rgba, 3, 1).is_err());
    }

    #[test]
    fn downscale_only_when_asked() {
        let rgba = vec![7u8; 100 * 50 * 4];
        let (out, w, h) = downscale(rgba.clone(), 100, 50, None);
        assert_eq!((w, h, out.len()), (100, 50, 100 * 50 * 4));
        let (out, w, h) = downscale(rgba, 100, 50, Some(50));
        assert_eq!((w, h, out.len()), (50, 25, 50 * 25 * 4));
    }
}
