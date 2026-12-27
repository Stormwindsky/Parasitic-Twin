// SPDX-License-Identifier: MIT-0 OR 0BSD
//! Reads the user's own Covetous SWF and turns it into a native data pack (game.bin).
use std::collections::HashMap;
use std::io::Cursor;
use swf::avm1::types::{Action, Value};
use swf::*;
use tiny_skia as sk;

const RASTER_SCALE: f32 = 0.8; // 300x400 stage shown at 240x320 at most

// Frame operations (must match engine/core.h)
const STOP: u8 = 1; const ROOT_NEXT: u8 = 2; const PLAY: u8 = 3; const STOP_SOUNDS: u8 = 4;
const LOOP_SOUND: u8 = 5; const SPEED: u8 = 6; const FOOD_LIMIT: u8 = 7; const FOOD_RESET: u8 = 8;
const MASH_RESET: u8 = 9; const SHAKE: u8 = 10; const SHAKE_OFF: u8 = 11; const EXPIRE: u8 = 12;
const ROOT_DEAD: u8 = 13; const FOOD_ADD: u8 = 14;

/// Color transform (RGB only, alpha is applied per instance by the engine).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Cx { m: [i32; 3], a: [i32; 3] }
const ID: Cx = Cx { m: [256; 3], a: [0; 3] };
impl Cx {
    fn then(self, child: Cx) -> Cx {
        let mut r = ID;
        for i in 0..3 {
            r.m[i] = self.m[i] * child.m[i] / 256;
            r.a[i] = self.m[i] * child.a[i] / 256 + self.a[i];
        }
        r
    }
    fn apply(self, c: &Color) -> sk::Color {
        let f = |v: u8, i: usize| (v as i32 * self.m[i] / 256 + self.a[i]).clamp(0, 255) as u8;
        sk::Color::from_rgba8(f(c.r, 0), f(c.g, 1), f(c.b, 2), c.a)
    }
}

struct Graphic { x: f32, y: f32, w: f32, h: f32, pw: u16, ph: u16, rgba: Vec<u8> }

#[derive(Clone)]
struct Inst { uid: u32, char_id: u16, depth: u16, m: [f32; 6], cx: Cx, alpha: f32, behavior: u8, clip_depth: u16 }

struct Frame { ops: Vec<(u8, f32)>, insts: Vec<(Inst, u16, bool)> }

struct Ctx<'a> {
    shapes: HashMap<u16, &'a Shape>,
    texts: HashMap<u16, &'a Text>,
    fonts: HashMap<u16, &'a swf::Font<'a>>,
    sprites: HashMap<u16, &'a Sprite<'a>>,
    sounds: Vec<(String, u32, u8, Vec<i16>)>,
    sound_ids: HashMap<String, usize>,
    graphics: Vec<Graphic>,
    clips: Vec<Vec<Frame>>,
    memo: HashMap<(u16, Cx), Option<(u16, bool)>>,
    version: u8,
    uid: u32,
}

// ---------------------------------------------------------------- vector shapes

type P = (i32, i32);
#[derive(Clone, Copy)]
struct Seg { a: P, c: Option<P>, b: P }

fn build_path(segs: &[Seg], map: &dyn Fn(P) -> (f32, f32)) -> Option<sk::Path> {
    let mut from: HashMap<P, Vec<usize>> = HashMap::new();
    for (i, s) in segs.iter().enumerate() { from.entry(s.a).or_default().push(i); }
    let mut used = vec![false; segs.len()];
    let mut pb = sk::PathBuilder::new();
    for i in 0..segs.len() {
        if used[i] { continue; }
        let p = map(segs[i].a);
        pb.move_to(p.0, p.1);
        let mut cur = Some(i);
        while let Some(j) = cur {
            used[j] = true;
            let s = segs[j];
            let b = map(s.b);
            match s.c { Some(c) => { let c = map(c); pb.quad_to(c.0, c.1, b.0, b.1) } None => pb.line_to(b.0, b.1) }
            cur = from.get(&s.b).and_then(|v| v.iter().copied().find(|&k| !used[k]));
        }
    }
    pb.finish()
}

fn paint_for(f: &FillStyle, cx: Cx, map: &dyn Fn(P) -> (f32, f32)) -> sk::Paint<'static> {
    let mut p = sk::Paint { anti_alias: true, ..Default::default() };
    match f {
        FillStyle::Color(c) => p.set_color(cx.apply(c)),
        FillStyle::LinearGradient(g) => {
            let m = g.matrix;
            let at = |x: f32| {
                let px = m.a.to_f32() * x + m.tx.get() as f32;
                let py = m.b.to_f32() * x + m.ty.get() as f32;
                let q = map((px as i32, py as i32));
                sk::Point::from_xy(q.0, q.1)
            };
            let stops = g.records.iter().map(|r| sk::GradientStop::new(r.ratio as f32 / 255.0, cx.apply(&r.color))).collect();
            if let Some(s) = sk::LinearGradient::new(at(-16384.0), at(16384.0), stops, sk::SpreadMode::Pad, sk::Transform::identity()) {
                p.shader = s;
            }
        }
        _ => p.set_color_rgba8(255, 0, 255, 255),
    }
    p
}

/// Draws one set of SWF shape records on a pixmap.
fn draw_records(pm: &mut sk::Pixmap, styles: &ShapeStyles, recs: &[ShapeRecord], cx: Cx, map: &dyn Fn(P) -> (f32, f32), px_per_twip: f32) {
    let mut fills: Vec<FillStyle> = styles.fill_styles.clone();
    let mut lines: Vec<LineStyle> = styles.line_styles.clone();
    let (mut f0, mut f1, mut ls) = (0usize, 0usize, 0usize);
    let mut pos: P = (0, 0);
    let mut fseg: Vec<Vec<Seg>> = vec![Vec::new(); fills.len()];
    let mut lseg: Vec<Vec<Seg>> = vec![Vec::new(); lines.len()];
    macro_rules! flush {
        () => {
            for (i, s) in fseg.iter().enumerate() {
                if let Some(path) = build_path(s, map) {
                    pm.fill_path(&path, &paint_for(&fills[i], cx, map), sk::FillRule::EvenOdd, sk::Transform::identity(), None);
                }
            }
            for (i, s) in lseg.iter().enumerate() {
                if let Some(path) = build_path(s, map) {
                    let stroke = sk::Stroke { width: (lines[i].width().get() as f32 * px_per_twip).max(1.0), ..Default::default() };
                    pm.stroke_path(&path, &paint_for(lines[i].fill_style(), cx, map), &stroke, sk::Transform::identity(), None);
                }
            }
        };
    }
    for r in recs {
        let seg = match r {
            ShapeRecord::StyleChange(sc) => {
                if let Some(ns) = &sc.new_styles {
                    flush!();
                    fills = ns.fill_styles.clone();
                    lines = ns.line_styles.clone();
                    fseg = vec![Vec::new(); fills.len()];
                    lseg = vec![Vec::new(); lines.len()];
                    (f0, f1, ls) = (0, 0, 0);
                }
                if let Some(m) = &sc.move_to { pos = (m.x.get(), m.y.get()); }
                if let Some(v) = sc.fill_style_0 { f0 = v as usize; }
                if let Some(v) = sc.fill_style_1 { f1 = v as usize; }
                if let Some(v) = sc.line_style { ls = v as usize; }
                continue;
            }
            ShapeRecord::StraightEdge { delta } => Seg { a: pos, c: None, b: (pos.0 + delta.dx.get(), pos.1 + delta.dy.get()) },
            ShapeRecord::CurvedEdge { control_delta, anchor_delta } => {
                let c = (pos.0 + control_delta.dx.get(), pos.1 + control_delta.dy.get());
                Seg { a: pos, c: Some(c), b: (c.0 + anchor_delta.dx.get(), c.1 + anchor_delta.dy.get()) }
            }
        };
        pos = seg.b;
        if f1 > 0 && f1 <= fseg.len() { fseg[f1 - 1].push(seg); }
        if f0 > 0 && f0 <= fseg.len() { fseg[f0 - 1].push(Seg { a: seg.b, c: seg.c, b: seg.a }); }
        if ls > 0 && ls <= lseg.len() { lseg[ls - 1].push(seg); }
    }
    flush!();
}

fn new_canvas(b: &Rectangle<Twips>) -> (Graphic, sk::Pixmap, f32) {
    let x = b.x_min.to_pixels() as f32;
    let y = b.y_min.to_pixels() as f32;
    let w = (b.x_max.to_pixels() as f32 - x).max(0.05);
    let h = (b.y_max.to_pixels() as f32 - y).max(0.05);
    let s = RASTER_SCALE.min(510.0 / w.max(h)); // keeps textures within 512x512 (3DS memory)
    let pw = (w * s).ceil().max(1.0) as u32;
    let ph = (h * s).ceil().max(1.0) as u32;
    let pm = sk::Pixmap::new(pw, ph).expect("pixmap");
    (Graphic { x, y, w, h, pw: pw as u16, ph: ph as u16, rgba: Vec::new() }, pm, s)
}

fn finish(mut g: Graphic, pm: sk::Pixmap) -> Graphic {
    g.rgba = pm.pixels().iter().flat_map(|p| { let c = p.demultiply(); [c.red(), c.green(), c.blue(), c.alpha()] }).collect();
    g
}

// ---------------------------------------------------------------- ActionScript

struct Script { words: Vec<String>, ops: Vec<(u8, f32)>, removes: bool, moves_frame: bool }

/// Minimal static reading of the AVM1 bytecode: we only need what Covetous uses.
fn read_script(code: &[u8], version: u8, sounds: &HashMap<String, usize>) -> Script {
    let mut rd = swf::avm1::read::Reader::new(code, version);
    let mut out = Script { words: Vec::new(), ops: Vec::new(), removes: false, moves_frame: false };
    let mut pool: Vec<String> = Vec::new();
    let mut st: Vec<String> = Vec::new();
    let mut attached = String::new();
    let enc = |s: &SwfStr| s.to_str_lossy(encoding_for(version)).into_owned();
    while let Ok(a) = rd.read_action() {
        match a {
            Action::End => break,
            Action::ConstantPool(c) => { pool = c.strings.iter().map(|s| enc(s)).collect(); out.words.extend(pool.clone()); }
            Action::Push(p) => for v in p.values {
                let s = match v {
                    Value::Str(s) => { let s = enc(s); out.words.push(s.clone()); s }
                    Value::ConstantPool(i) => pool.get(i as usize).cloned().unwrap_or_default(),
                    Value::Int(i) => i.to_string(),
                    Value::Float(f) => f.to_string(),
                    Value::Double(f) => f.to_string(),
                    Value::Bool(b) => b.to_string(),
                    _ => String::new(),
                };
                st.push(s);
            },
            Action::GetVariable => {}
            Action::GetMember => { let m = st.pop().unwrap_or_default(); let o = st.pop().unwrap_or_default(); st.push(format!("{o}.{m}")); }
            Action::SetMember | Action::SetVariable => {
                let v = st.pop().unwrap_or_default();
                let mut name = st.pop().unwrap_or_default();
                if matches!(a, Action::SetMember) { let o = st.pop().unwrap_or_default(); name = format!("{o}.{name}"); }
                let n = v.parse::<f32>().unwrap_or(0.0);
                match name.as_str() {
                    "_root.speed" => out.ops.push((SPEED, n)),
                    "_root.foodlimit" => out.ops.push((FOOD_LIMIT, n)),
                    "_root.food" => out.ops.push(if v == "sum" { (FOOD_ADD, 1.0) } else { (FOOD_RESET, 0.0) }),
                    "_root.mash" => out.ops.push((MASH_RESET, 0.0)),
                    "_root.doShake" if v == "false" => out.ops.push((SHAKE_OFF, 0.0)),
                    "shake" => out.ops.push((SHAKE, n)),
                    _ => {}
                }
            }
            Action::Add2 | Action::Add => { st.pop(); st.pop(); st.push("sum".into()); }
            Action::NewObject | Action::CallFunction => {
                let _name = st.pop();
                let n: usize = st.pop().and_then(|v| v.parse().ok()).unwrap_or(0);
                for _ in 0..n { st.pop(); }
                st.push("obj".into());
            }
            Action::CallMethod => {
                let name = st.pop().unwrap_or_default();
                let obj = st.pop().unwrap_or_default();
                let n: usize = st.pop().and_then(|v| v.parse().ok()).unwrap_or(0);
                let args: Vec<String> = (0..n).map(|_| st.pop().unwrap_or_default()).collect();
                match name.as_str() {
                    "attachSound" => attached = args.first().cloned().unwrap_or_default(),
                    "start" if args.get(1).and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0) > 1.0 => {
                        if let Some(&i) = sounds.get(&attached) { out.ops.push((LOOP_SOUND, i as f32)); }
                    }
                    "nextFrame" => { out.moves_frame = true; if obj == "_root" { out.ops.push((ROOT_NEXT, 0.0)); } }
                    "gotoAndStop" if args.first().is_some_and(|s| s == "dead") => out.ops.push((ROOT_DEAD, 0.0)),
                    _ => {}
                }
                st.push("ret".into());
            }
            Action::Pop => { st.pop(); }
            Action::Stop => out.ops.push((STOP, 0.0)),
            Action::Play => out.ops.push((PLAY, 0.0)),
            Action::NextFrame => out.moves_frame = true,
            Action::StopSounds => out.ops.push((STOP_SOUNDS, 0.0)),
            Action::RemoveSprite => { out.removes = true; out.ops.push((EXPIRE, 0.0)); }
            _ => {}
        }
    }
    // `if (food == limit) nextFrame()` is conditional: FOOD_ADD already does that test.
    if out.ops.iter().any(|o| o.0 == FOOD_ADD) { out.ops.retain(|o| o.0 != ROOT_NEXT); }
    out
}

fn encoding_for(version: u8) -> &'static swf::Encoding { SwfStr::encoding_for_version(version) }

/// onClipEvent scripts become a native behaviour.
fn classify(ca: &ClipActions, version: u8) -> u8 {
    let mut words = Vec::new();
    let mut removes = false;
    for r in &ca.records {
        let s = read_script(r.action_data, version, &HashMap::new());
        removes |= s.removes;
        words.extend(s.words);
    }
    let has = |w: &str| words.iter().any(|x| x == w);
    if has("getBytesLoaded") { 0 }
    else if has("mash") { 7 }
    else if has("hitTest") && removes { 4 }               // food
    else if has("hitTest") && has("attachSound") { 5 }    // red crosses
    else if has("hitTest") && has("speed") { 1 }          // wall
    else if has("hitTest") { 2 }                          // wall with the fixed 0.3 push
    else if has("isDown") && has("speed") { 3 }           // player
    else if has("isDown") { 6 }                           // press any arrow
    else { 0 }
}

// ---------------------------------------------------------------- timeline

impl<'a> Ctx<'a> {
    fn character(&mut self, id: u16, cx: Cx) -> Option<(u16, bool)> {
        if let Some(r) = self.memo.get(&(id, cx)) { return *r; }
        let r = if let Some(s) = self.shapes.get(&id).copied() {
            let (g, mut pm, scale) = new_canvas(&s.shape_bounds);
            let (x0, y0) = (s.shape_bounds.x_min.get(), s.shape_bounds.y_min.get());
            let k = scale / 20.0;
            draw_records(&mut pm, &s.styles, &s.shape, cx, &|p| ((p.0 - x0) as f32 * k, (p.1 - y0) as f32 * k), k);
            self.graphics.push(finish(g, pm));
            Some((self.graphics.len() as u16 - 1, false))
        } else if let Some(t) = self.texts.get(&id).copied() {
            let g = self.text(t, cx);
            self.graphics.push(g);
            Some((self.graphics.len() as u16 - 1, false))
        } else if let Some(s) = self.sprites.get(&id).copied() {
            let slot = self.clips.len();
            self.clips.push(Vec::new());
            let frames = self.timeline(&s.tags, cx, false);
            self.clips[slot] = frames;
            Some((slot as u16, true))
        } else {
            None
        };
        self.memo.insert((id, cx), r);
        r
    }

    fn text(&mut self, t: &Text, cx: Cx) -> Graphic {
        let (g, mut pm, scale) = new_canvas(&t.bounds);
        let (x0, y0) = (t.bounds.x_min.get() as f32, t.bounds.y_min.get() as f32);
        let (mut font, mut color, mut x, mut y, mut height) = (0u16, Color { r: 0, g: 0, b: 0, a: 255 }, 0i32, 0i32, 0f32);
        for r in &t.records {
            if let Some(v) = r.font_id { font = v; }
            if let Some(v) = &r.color { color = v.clone(); }
            if let Some(v) = r.x_offset { x = v.get(); }
            if let Some(v) = r.y_offset { y = v.get(); }
            if let Some(v) = r.height { height = v.get() as f32; }
            let Some(f) = self.fonts.get(&font).copied() else { continue };
            let em = if f.version >= 3 { 20480.0 } else { 1024.0 };
            let styles = ShapeStyles { fill_styles: vec![FillStyle::Color(color.clone())], line_styles: vec![] };
            let m = t.matrix;
            for gl in &r.glyphs {
                if let Some(glyph) = f.glyphs.get(gl.index as usize) {
                    let k = height / em;
                    let (gx, gy) = (x as f32, y as f32);
                    let map = |p: P| {
                        let (u, v) = (p.0 as f32 * k + gx, p.1 as f32 * k + gy);
                        let tx = m.a.to_f32() * u + m.c.to_f32() * v + m.tx.get() as f32;
                        let ty = m.b.to_f32() * u + m.d.to_f32() * v + m.ty.get() as f32;
                        ((tx - x0) * scale / 20.0, (ty - y0) * scale / 20.0)
                    };
                    let mut recs = Vec::new();
                    for rec in &glyph.shape_records {
                        let mut rec = rec.clone();
                        if let ShapeRecord::StyleChange(sc) = &mut rec {
                            if sc.fill_style_0.is_some_and(|v| v > 0) { sc.fill_style_0 = Some(1); }
                            if sc.fill_style_1.is_some_and(|v| v > 0) { sc.fill_style_1 = Some(1); }
                        }
                        recs.push(rec);
                    }
                    draw_records(&mut pm, &styles, &recs, cx, &map, scale / 20.0);
                }
                x += gl.advance;
            }
        }
        finish(g, pm)
    }

    fn timeline(&mut self, tags: &'a [Tag<'a>], cx: Cx, is_root: bool) -> Vec<Frame> {
        let mut display: Vec<Inst> = Vec::new();
        let mut frames = Vec::new();
        let mut ops = Vec::new();
        for tag in tags {
            match tag {
                Tag::DoAction(code) => ops.extend(read_script(code, self.version, &self.sound_ids).ops),
                Tag::RemoveObject(r) => display.retain(|i| i.depth != r.depth),
                Tag::PlaceObject(p) => {
                    let old = display.iter().position(|i| i.depth == p.depth);
                    let mut inst = match (&p.action, old) {
                        (PlaceObjectAction::Modify, Some(o)) => display[o].clone(),
                        (PlaceObjectAction::Replace(id), Some(o)) => { let mut i = display[o].clone(); i.char_id = *id; self.uid += 1; i.uid = self.uid; i }
                        (PlaceObjectAction::Place(id), _) | (PlaceObjectAction::Replace(id), None) => {
                            self.uid += 1;
                            Inst { uid: self.uid, char_id: *id, depth: p.depth, m: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], cx: ID, alpha: 1.0, behavior: 0, clip_depth: 0 }
                        }
                        _ => continue,
                    };
                    if let Some(m) = p.matrix {
                        inst.m = [m.a.to_f32(), m.b.to_f32(), m.c.to_f32(), m.d.to_f32(), m.tx.to_pixels() as f32, m.ty.to_pixels() as f32];
                    }
                    if let Some(c) = &p.color_transform {
                        inst.cx = Cx {
                            m: [c.r_multiply, c.g_multiply, c.b_multiply].map(|v| (v.to_f32() * 256.0) as i32),
                            a: [c.r_add as i32, c.g_add as i32, c.b_add as i32],
                        };
                        inst.alpha = (c.a_multiply.to_f32() + c.a_add as f32 / 255.0).clamp(0.0, 1.0);
                    }
                    if let Some(ca) = &p.clip_actions { inst.behavior = classify(ca, self.version); }
                    // A mask: it hides itself and limits the next siblings up to `clip_depth`.
                    if let Some(d) = p.clip_depth { inst.clip_depth = d; inst.behavior = 8; }
                    if let Some(o) = old { display.remove(o); }
                    display.push(inst);
                }
                Tag::ShowFrame => {
                    display.sort_by_key(|i| i.depth);
                    let mut insts = Vec::new();
                    // Root frame 1 is the web preloader and advertisement: it is left out.
                    if !(is_root && frames.is_empty()) {
                        for i in &display {
                            if let Some((r, is_clip)) = self.character(i.char_id, cx.then(i.cx)) {
                                insts.push((i.clone(), r, is_clip));
                            }
                        }
                        for k in 0..insts.len() {
                            if insts[k].0.behavior == 8 {
                                let n = insts[k + 1..].iter().take_while(|x| x.0.depth <= insts[k].0.clip_depth).count();
                                insts[k].0.alpha = n as f32; // for masks: number of masked siblings
                            }
                        }
                    } else {
                        ops.clear();
                    }
                    frames.push(Frame { ops: std::mem::take(&mut ops), insts });
                }
                _ => {}
            }
        }
        frames
    }
}

fn decode_mp3(data: &[u8]) -> Result<(u32, u8, Vec<i16>), String> {
    use symphonia::core::{audio::SampleBuffer, codecs::DecoderOptions, formats::FormatOptions, io::MediaSourceStream, meta::MetadataOptions, probe::Hint};
    // SWF MP3 data starts with a 2 byte "seek samples" field.
    let skip = u16::from_le_bytes([data[0], data[1]]) as usize;
    let mss = MediaSourceStream::new(Box::new(Cursor::new(data[2..].to_vec())), Default::default());
    let probed = symphonia::default::get_probe()
        .format(Hint::new().with_extension("mp3"), mss, &FormatOptions::default(), &MetadataOptions::default())
        .map_err(|e| e.to_string())?;
    let mut fmt = probed.format;
    let track = fmt.default_track().ok_or("no audio track")?;
    let mut dec = symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default()).map_err(|e| e.to_string())?;
    let (mut rate, mut ch, mut out) = (44100, 1u8, Vec::new());
    while let Ok(p) = fmt.next_packet() {
        let Ok(buf) = dec.decode(&p) else { continue };
        rate = buf.spec().rate;
        ch = buf.spec().channels.count() as u8;
        let mut s = SampleBuffer::<i16>::new(buf.capacity() as u64, *buf.spec());
        s.copy_interleaved_ref(buf);
        out.extend_from_slice(s.samples());
    }
    out.drain(..(skip * ch as usize).min(out.len()));
    Ok((rate, ch, out))
}

// ---------------------------------------------------------------- entry point

pub fn convert(swf_bytes: &[u8], log: &dyn Fn(String)) -> Result<Vec<u8>, String> {
    let buf = swf::decompress_swf(swf_bytes).map_err(|e| format!("Not a readable SWF: {e}"))?;
    let movie = swf::parse_swf(&buf).map_err(|e| format!("SWF parse error: {e}"))?;
    let version = movie.header.version();
    let mut ctx = Ctx {
        shapes: HashMap::new(), texts: HashMap::new(), fonts: HashMap::new(), sprites: HashMap::new(),
        sounds: Vec::new(), sound_ids: HashMap::new(), graphics: Vec::new(), clips: vec![Vec::new()],
        memo: HashMap::new(), version, uid: 0,
    };
    let mut raw_sounds = HashMap::new();
    let mut names = HashMap::new();
    let mut bg = [0u8, 0, 0];
    for tag in &movie.tags {
        match tag {
            Tag::DefineShape(s) => { ctx.shapes.insert(s.id, s); }
            Tag::DefineText(t) | Tag::DefineText2(t) => { ctx.texts.insert(t.id, t); }
            Tag::DefineFont2(f) => { ctx.fonts.insert(f.id, f); }
            Tag::DefineSprite(s) => { ctx.sprites.insert(s.id, s); }
            Tag::DefineSound(s) => { raw_sounds.insert(s.id, s); }
            Tag::ExportAssets(v) => for a in v { names.insert(a.id, a.name.to_str_lossy(encoding_for(version)).into_owned()); },
            Tag::SetBackgroundColor(c) => bg = [c.r, c.g, c.b],
            _ => {}
        }
    }
    for (id, name) in &names {
        let Some(s) = raw_sounds.get(id) else { continue };
        if s.format.compression != AudioCompression::Mp3 { log(format!("Sound '{name}' is not MP3, skipped")); continue; }
        let (rate, ch, pcm) = decode_mp3(s.data)?;
        ctx.sound_ids.insert(name.clone(), ctx.sounds.len());
        ctx.sounds.push((name.clone(), rate, ch, pcm));
    }
    log(format!("{} sounds decoded", ctx.sounds.len()));
    let root = ctx.timeline(&movie.tags, ID, true);
    if root.len() != 26 {
        return Err(format!("This does not look like Covetous (expected 26 frames, found {}).", root.len()));
    }
    ctx.clips[0] = root;
    log(format!("{} graphics, {} movie clips", ctx.graphics.len(), ctx.clips.len()));

    let mut o = Vec::new();
    macro_rules! put { ($v:expr) => { o.extend_from_slice(&$v.to_le_bytes()) } }
    o.extend_from_slice(b"CVT1");
    o.extend_from_slice(&[bg[0], bg[1], bg[2], 0]);
    put!(ctx.graphics.len() as u32);
    put!(ctx.sounds.len() as u32);
    put!(ctx.clips.len() as u32);
    for g in &ctx.graphics {
        put!(g.x); put!(g.y); put!(g.w); put!(g.h); put!(g.pw); put!(g.ph);
        o.extend_from_slice(&g.rgba);
    }
    for (name, rate, ch, pcm) in &ctx.sounds {
        let mut n = [0u8; 8];
        for (d, s) in n.iter_mut().zip(name.bytes().take(7)) { *d = s; }
        o.extend_from_slice(&n);
        put!(*rate);
        put!(*ch as u32);
        put!(pcm.len() as u32);
        for s in pcm { put!(s); }
        if pcm.len() % 2 == 1 { put!(0i16); }
    }
    for frames in &ctx.clips {
        put!(frames.len() as u32);
        for f in frames {
            put!(f.ops.len() as u32);
            for (op, arg) in &f.ops { put!(*op as u32); put!(arg); }
            put!(f.insts.len() as u32);
            for (i, r, is_clip) in &f.insts {
                put!(i.uid);
                put!(*r);
                o.push(*is_clip as u8);
                o.push(i.behavior);
                for v in i.m { put!(v); }
                put!(i.alpha);
            }
        }
    }
    Ok(o)
}
