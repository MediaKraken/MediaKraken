//! Renders the irdb `(protocol, device, subdevice, function)` notation into
//! raw mark/space timings.
//!
//! The irdb CSVs carry only the compact notation; the waveform for a code
//! is what MakeHex (and IrScrutinizer, per irdb's README) renders from it.
//! This is a port of MakeHex's IRP engine (John S. Fine, MakeHex v4/v5)
//! driven by the same `.irp` protocol descriptions MakeHex ships, bundled
//! under `protocols/`. The port reproduces the expression parser
//! (`parseVal`), the form interpreter (`genHex`) and the bit packing, so an
//! imported row can carry its rendered signal next to the identifiers.
//!
//! Output: comma-separated microsecond durations, mark and space
//! alternating, starting with a mark — the single frame only (no
//! message-time padding and no repeat section: those are transmission
//! cadence, not part of the code). Consecutive same-type intervals are
//! merged into one duration, exactly like the engine's waveform model: a
//! mark directly followed by another mark is one continuous mark.

use std::collections::HashMap;

// ---------------------------------------------------------------- protocol
// data

/// The bundled MakeHex protocol descriptions, keyed by file name without
/// extension (lowercased, non-alphanumerics dropped). `Irp::parse` skips
/// the entries whose file does not carry a usable form.
const PROTOCOL_FILES: &[(&str, &str)] = &[
    ("aiwa", include_str!("../protocols/aiwa.irp")),
    ("async", include_str!("../protocols/async.irp")),
    ("blaupunkt", include_str!("../protocols/blaupunkt.irp")),
    ("dac4", include_str!("../protocols/DAC4.irp")),
    ("dell", include_str!("../protocols/Dell.irp")),
    ("denon", include_str!("../protocols/denon.irp")),
    ("denonk", include_str!("../protocols/Denon-K.irp")),
    ("dgtec", include_str!("../protocols/Dgtec.irp")),
    ("dishplayer_network", include_str!("../protocols/DishPlayer_Network.irp")),
    ("dreambox", include_str!("../protocols/Dreambox.irp")),
    ("emerson", include_str!("../protocols/emerson.irp")),
    ("f12", include_str!("../protocols/f12.irp")),
    ("fujitsu", include_str!("../protocols/fujitsu.irp")),
    ("furby", include_str!("../protocols/Furby.irp")),
    ("gi4dtv", include_str!("../protocols/GI4dtv.irp")),
    ("gicable", include_str!("../protocols/GI_cable.irp")),
    ("imonpc", include_str!("../protocols/imonpc.irp")),
    ("ipod", include_str!("../protocols/iPod.irp")),
    ("jerrold", include_str!("../protocols/Jerrold.irp")),
    ("jvc", include_str!("../protocols/jvc.irp")),
    ("jvctwoframes", include_str!("../protocols/jvc_two_frames.irp")),
    ("kaseikyo", include_str!("../protocols/Kaseikyo.irp")),
    ("kramer", include_str!("../protocols/Kramer.irp")),
    ("lumagen", include_str!("../protocols/lumagen.irp")),
    ("mce", include_str!("../protocols/mce.irp")),
    ("mitsubishi", include_str!("../protocols/Mitsubishi.irp")),
    ("nec1", include_str!("../protocols/nec1.irp")),
    ("nec2", include_str!("../protocols/nec2.irp")),
    ("necx1", include_str!("../protocols/NECx1.irp")),
    ("necx2", include_str!("../protocols/NECx2.irp")),
    ("nokia32", include_str!("../protocols/Nokia32.irp")),
    ("nokia32single", include_str!("../protocols/Nokia32single.irp")),
    ("panasonic", include_str!("../protocols/panasonic.irp")),
    ("panasonic2", include_str!("../protocols/panasonic2.irp")),
    ("panasonicold", include_str!("../protocols/Panasonic_Old.IRP")),
    ("pioneer", include_str!("../protocols/pioneer.irp")),
    ("pioneer2", include_str!("../protocols/pioneer2.irp")),
    ("polycom", include_str!("../protocols/Polycom.irp")),
    ("proton", include_str!("../protocols/Proton.irp")),
    ("rc5", include_str!("../protocols/rc5.irp")),
    ("rc5odd", include_str!("../protocols/rc5odd.irp")),
    ("rc5x", include_str!("../protocols/rc5x.irp")),
    ("rc6", include_str!("../protocols/rc6.irp")),
    ("rc6ml", include_str!("../protocols/rc6-M-L.irp")),
    ("rca", include_str!("../protocols/rca.irp")),
    ("recs8045", include_str!("../protocols/recs80_45.irp")),
    ("recs8068", include_str!("../protocols/recs80_68.irp")),
    ("russound", include_str!("../protocols/russound.irp")),
    ("sagem", include_str!("../protocols/sagem.irp")),
    ("samsung20", include_str!("../protocols/Samsung20.irp")),
    ("samsung36", include_str!("../protocols/Samsung36.irp")),
    ("sharp", include_str!("../protocols/sharp.irp")),
    ("sony12", include_str!("../protocols/Sony12.IRP")),
    ("sony15", include_str!("../protocols/Sony15.IRP")),
    ("sony20", include_str!("../protocols/Sony20.IRP")),
    ("streamzap", include_str!("../protocols/streamzap.irp")),
    ("teack", include_str!("../protocols/Teac-K.irp")),
    ("thomson", include_str!("../protocols/Thomson.irp")),
    ("tivonec", include_str!("../protocols/Tivo-Nec1.irp")),
    ("tivx", include_str!("../protocols/TViX.irp")),
    ("x10ir", include_str!("../protocols/x10ir.irp")),
    ("xmp", include_str!("../protocols/XMP.irp")),
];

/// Maps an irdb protocol name onto a bundled description. The match is
/// case-insensitive on the raw name; names without an entry render as
/// `None` and the row's timings column stays NULL.
///
/// The NEC family variants (`NEC1-y1/y2/y3/f16/rnc`, `48-NEC1/48-NEC2`)
/// all fit the 32/48-bit `D/S/F` frames of nec1/nec2 (their value ranges
/// are within the fields' widths), and RECS80 takes the 45-bit
/// description — the common variant. `Tivo unit=N` all render through the
/// Tivo-Nec1 description.
fn protocol_key(name: &str) -> Option<&'static str> {
    let name = name.trim().to_ascii_lowercase();
    Some(match name.as_str() {
        "nec" | "nec1" | "nec1-y1" | "nec1-y2" | "nec1-y3" | "nec1-f16" | "nec1-rnc" | "48-nec1" => {
            "nec1"
        }
        "nec2" | "nec2-f16" | "48-nec2" => "nec2",
        "necx1" => "necx1",
        "necx2" => "necx2",
        "tivo unit=0"
        | "tivo unit=1"
        | "tivo unit=2"
        | "tivo unit=3"
        | "tivo unit=4"
        | "tivo unit=5"
        | "tivo unit=6"
        | "tivo unit=7"
        | "tivo unit=8"
        | "tivo unit=9" => "tivonec",
        "rc5" | "rc5-7f" => "rc5",
        "rc5x" => "rc5x",
        "rc6" | "rc6-6-20" => "rc6",
        "mce" => "mce",
        "jvc" | "jvc-48" => "jvc",
        "jvc{2}" => "jvctwoframes",
        "sony12" => "sony12",
        "sony15" => "sony15",
        "sony20" => "sony20",
        "panasonic" => "panasonic",
        "panasonic2" => "panasonic2",
        "panasonic_old" => "panasonicold",
        "denon" | "denon{1}" | "denon{2}" => "denon",
        "denon-k" => "denonk",
        "pioneer" => "pioneer",
        "mitsubishi" => "mitsubishi",
        "aiwa" => "aiwa",
        "sharp" | "sharp{1}" | "sharp{2}" | "sharpdvd" => "sharp",
        "fujitsu" => "fujitsu",
        "g.i.cable" => "gicable",
        "g.i.4dtv" | "directv" => "gi4dtv",
        "dish_network" | "dishplayer" => "dishplayer_network",
        "recs80" => "recs8045",
        "nokia32" | "nokia" => "nokia32",
        "proton" => "proton",
        "rca" | "rca-38" | "rca(old)" | "rca-38(old)" => "rca",
        "xmp" | "xmp-1" | "xmp-2" => "xmp",
        "dgtec" => "dgtec",
        "thomson" | "thomson7" => "thomson",
        "samsung20" => "samsung20",
        "samsung36" => "samsung36",
        "emerson" => "emerson",
        "blaupunkt" => "blaupunkt",
        "f12" => "f12",
        "jerrold" => "jerrold",
        "streamzap" => "streamzap",
        "lumagen" => "lumagen",
        "teac-k" => "teack",
        _ => return None,
    })
}

// ---------------------------------------------------------------- engine

/// One parsed `.irp` description (the IRP class of MakeHex). The render
/// state (`hex`, `cumulative`, `pending_bits`) lives on the struct like
/// the original: renders happen sequentially during the import.
struct Irp {
    frequency: f64,
    time_base: f64,
    message_time: f64,
    /// Bit-pattern string per hex digit value (`Zero=`/`One=`/.../`N=`);
    /// `bit_group` is the smallest power of two above the highest defined
    /// digit — how many bits one pattern carries.
    digits: Vec<Option<String>>,
    bit_group: i64,
    prefix: Option<String>,
    suffix: Option<String>,
    r_prefix: Option<String>,
    r_suffix: Option<String>,
    msb: bool,
    /// `Default X=` / `Define X=` expressions, indexed by letter.
    def: Vec<Option<String>>,
    /// Current value of each letter (D/S/F/N/...), set per render.
    value: Vec<i64>,
    form: Option<String>,
    /// `DEVICE=` pair: [0] = device, [1] = subdevice (-1 when the file
    /// declares one value; a second value clears the S default).
    device: [i32; 2],
    /// `FUNCTION=` ranges; the `min..max` form stores `[min, -1, max, -1]`
    /// (a function-only range).
    functions: [i32; 4],
    // Render state.
    hex: Vec<f64>,
    cumulative: f64,
    pending_bits: i64,
}

/// One parsed expression value: a number plus the bit-field width the
/// `:n[:m]` suffix asked for (0 = plain value, <0 = absolute µs marker),
/// and the input position the parse ended at (the C++ version walks a
/// `char*&`).
#[derive(Clone, Copy)]
struct Value {
    val: f64,
    bits: i64,
    pos_after: usize,
}

// Expression-parser precedence levels (the C++ enum): the `:` field
// selector binds tightest, then `+`/`-`/`^`, then `*`, then the unary
// prefix. A level of 0 means "full precedence".
const PREC_COLON: i32 = 1;
const PREC_PLUS: i32 = 2;
const PREC_TIMES: i32 = 3;
const PREC_UNARY: i32 = 4;

impl Irp {
    fn new() -> Self {
        Self {
            frequency: 38400.0,
            time_base: 1.0,
            message_time: 0.0,
            digits: vec![None; 16],
            bit_group: 2,
            prefix: None,
            suffix: None,
            r_prefix: None,
            r_suffix: None,
            msb: false,
            def: vec![None; 26],
            value: vec![0; 26],
            form: None,
            device: [-1, -1],
            functions: [-1; 4],
            hex: Vec::new(),
            cumulative: 0.0,
            pending_bits: 2,
        }
    }

    /// Parses one `.irp` description the way `readIrpFile` does: every
    /// line is uppercased with spaces/tabs stripped and a `'` comment,
    /// then matched against the keywords. Returns `None` for a file the
    /// engine would reject (no form, missing 0/1 digit patterns, no
    /// function range).
    fn parse(contents: &str) -> Option<Self> {
        let mut irp = Self::new();
        for raw_line in contents.lines() {
            // Processed line: uppercase, no spaces/tabs, cut at a quote.
            let mut line = String::with_capacity(raw_line.len());
            for ch in raw_line.chars() {
                if ch == '\'' {
                    break;
                }
                if ch != ' ' && ch != '\t' {
                    line.push(ch.to_ascii_uppercase());
                }
            }
            let bytes = line.as_bytes();
            // One keyword match per line, like the C++ match()/if-chain:
            // the result is the slice after the matched keyword.
            let kw = |keyword: &str| -> Option<&[u8]> {
                if line.starts_with(keyword) {
                    Some(&bytes[keyword.len()..])
                } else {
                    None
                }
            };
            if let Some(r) = kw("FREQUENCY=") {
                let val = irp.parse_val(r, 0, 0);
                irp.frequency = val.val;
            } else if let Some(r) = kw("TIMEBASE=") {
                let val = irp.parse_val(r, 0, 0);
                irp.time_base = val.val;
            } else if let Some(r) = kw("MESSAGETIME=") {
                let mut val = irp.parse_val(r, 0, 0);
                if val.bits == 0 {
                    val.val *= irp.time_base;
                }
                irp.message_time = val.val;
            } else if bytes.len() >= 2 && bytes[0].is_ascii_digit() && bytes[1] == b'=' {
                irp.set_digit((bytes[0] - b'0') as usize, &line[2..]);
            } else if bytes.len() >= 3
                && bytes[0] == b'1'
                && (b'0'..=b'5').contains(&bytes[1])
                && bytes[2] == b'='
            {
                irp.set_digit(10 + (bytes[1] - b'0') as usize, &line[3..]);
            } else if let Some(r) = kw("ZERO=") {
                irp.set_digit(0, &String::from_utf8_lossy(r));
            } else if let Some(r) = kw("ONE=") {
                irp.set_digit(1, &String::from_utf8_lossy(r));
            } else if let Some(r) = kw("TWO=") {
                irp.set_digit(2, &String::from_utf8_lossy(r));
            } else if let Some(r) = kw("THREE=") {
                irp.set_digit(3, &String::from_utf8_lossy(r));
            } else if let Some(r) = kw("PREFIX=") {
                irp.prefix = Some(String::from_utf8_lossy(r).into_owned());
            } else if let Some(r) = kw("SUFFIX=") {
                irp.suffix = Some(String::from_utf8_lossy(r).into_owned());
            } else if let Some(r) = kw("R-PREFIX=") {
                irp.r_prefix = Some(String::from_utf8_lossy(r).into_owned());
            } else if let Some(r) = kw("R-SUFFIX=") {
                irp.r_suffix = Some(String::from_utf8_lossy(r).into_owned());
            } else if line.starts_with("FIRSTBIT=MSB") {
                irp.msb = true;
            } else if let Some(r) = kw("FORM=") {
                irp.form = Some(String::from_utf8_lossy(r).into_owned());
            } else if let Some(r) = kw("DEFINE").or_else(|| kw("DEFAULT")) {
                // r is what follows the keyword; the three spellings the
                // engine accepts ("define X=...", "define = X as ...",
                // "define X as ...") all end with the letter at a fixed
                // offset and the expression after it.
                if r.len() >= 2 && r[1] == b'=' {
                    irp.def[(r[0] - b'A') as usize] = Some(String::from_utf8_lossy(&r[2..]).into_owned());
                } else if r.len() >= 4 && r[0] == b'=' && r[2] == b'A' && r[3] == b'S' {
                    irp.def[(r[1] - b'A') as usize] = Some(String::from_utf8_lossy(&r[4..]).into_owned());
                } else if r.len() >= 3 && r[1] == b'A' && r[2] == b'S' {
                    irp.def[(r[0] - b'A') as usize] = Some(String::from_utf8_lossy(&r[3..]).into_owned());
                }
            } else if let Some(r) = kw("DEVICE=") {
                Irp::get_pair(r, &mut irp.device);
            } else if let Some(r) = kw("FUNCTION=") {
                Irp::get_pair(r, &mut irp.functions[..2]);
                // The `min..max` range form: the second pair lands in the
                // upper half of the range array.
                if r.len() >= 2 && r[0] == b'.' && r[1] == b'.' {
                    Irp::get_pair(&r[2..], &mut irp.functions[2..]);
                }
            }
        }

        // A declared second device/function value replaces the default
        // expression for S/N (the engine clears it).
        if irp.device[1] >= 0 {
            irp.def[('S' as u8 - b'A') as usize] = None;
        }
        if irp.functions[1] >= 0 {
            irp.def[('N' as u8 - b'A') as usize] = None;
        }
        if irp.form.is_none()
            || irp.digits[0].is_none()
            || irp.digits[1].is_none()
            || irp.functions[0] == -1
        {
            return None;
        }
        Some(irp)
    }

    /// Stores a digit's bit-pattern string and grows `bit_group` to the
    /// next power of two when the digit needs more bits.
    fn set_digit(&mut self, d: usize, pattern: &str) {
        if d < 16 {
            self.digits[d] = Some(pattern.to_string());
        }
        while (d as i64) >= self.bit_group {
            self.bit_group <<= 1;
        }
    }

    /// Parses the two `.`-separated integers of `DEVICE=`/`FUNCTION=`.
    /// The second slot stays -1 when the line carries one value (the
    /// `min..max` form leaves it for the caller's range handling).
    fn get_pair(input: &[u8], result: &mut [i32]) {
        let mut pos = 0usize;
        for slot in result.iter_mut() {
            let mut num: i32 = 0;
            while pos < input.len() && input[pos].is_ascii_digit() {
                num = num * 10 + (input[pos] - b'0') as i32;
                pos += 1;
            }
            *slot = num;
            // Continue only on a ".<digit>" separator; ".." stops here
            // (the caller checks for the range form).
            if pos + 1 >= input.len() || input[pos] != b'.' || !input[pos + 1].is_ascii_digit() {
                break;
            }
            pos += 1;
        }
    }

    /// The engine's expression parser. `pos` walks the input; `prec`
    /// selects which postfix operators still bind at this level.
    fn parse_val(&self, input: &[u8], mut pos: usize, prec: i32) -> Value {
        let mut result = Value {
            val: 0.0,
            bits: 0,
            pos_after: pos,
        };
        let ch = *input.get(pos).unwrap_or(&0);
        if ch.is_ascii_uppercase() {
            let ndx = (ch - b'A') as usize;
            pos += 1;
            if let Some(def) = self.def[ndx].clone() {
                result = self.parse_val(def.as_bytes(), 0, 0);
            } else {
                result.val = self.value[ndx] as f64;
                result.bits = 0;
            }
        } else if ch.is_ascii_digit() {
            result.bits = 0;
            result.val = 0.0;
            loop {
                let d = *input.get(pos).unwrap_or(&0);
                if !d.is_ascii_digit() {
                    break;
                }
                result.val = result.val * 10.0 + (d - b'0') as f64;
                pos += 1;
            }
        } else {
            match ch {
                b'-' => {
                    pos += 1;
                    // The C++ version parses into `result` itself, so the
                    // inner bit width carries through to the negation.
                    let v = self.parse_val(input, pos, PREC_UNARY);
                    result.val = -v.val;
                    result.bits = v.bits;
                    pos = v.pos_after;
                    if result.bits > 0 {
                        result.bits = 0;
                    }
                }
                b'~' => {
                    pos += 1;
                    let v = self.parse_val(input, pos, PREC_UNARY);
                    result.val = -(v.val + 1.0);
                    result.bits = v.bits;
                    pos = v.pos_after;
                    if result.bits > 0 {
                        result.val = (result.val as i64 & mask(result.bits as u32)) as f64;
                    }
                }
                b'(' => {
                    pos += 1;
                    let v = self.parse_val(input, pos, 0);
                    result.val = v.val;
                    result.bits = v.bits;
                    pos = v.pos_after;
                    if *input.get(pos).unwrap_or(&0) == b')' {
                        pos += 1;
                    }
                }
                _ => {}
            }
        }
        // M/U suffixes: absolute µs markers (M scales by 1000 first).
        if *input.get(pos).unwrap_or(&0) == b'M' {
            result.val *= 1000.0;
            result.bits = -1;
            pos += 1;
        } else if *input.get(pos).unwrap_or(&0) == b'U' {
            result.bits = -1;
            pos += 1;
        }
        // Postfix operators, tightest-binding level first.
        loop {
            let next = *input.get(pos).unwrap_or(&0);
            if prec < PREC_TIMES && next == b'*' {
                pos += 1;
                let v = self.parse_val(input, pos, PREC_TIMES);
                result.val *= v.val;
                pos = v.pos_after;
                if result.bits > 0 {
                    result.bits = 0;
                }
                continue;
            }
            if prec < PREC_PLUS {
                match next {
                    b'+' => {
                        pos += 1;
                        let v = self.parse_val(input, pos, PREC_PLUS);
                        result.val += v.val;
                        pos = v.pos_after;
                        if result.bits > 0 {
                            result.bits = 0;
                        }
                        continue;
                    }
                    b'-' => {
                        pos += 1;
                        let v = self.parse_val(input, pos, PREC_PLUS);
                        result.val -= v.val;
                        pos = v.pos_after;
                        if result.bits > 0 {
                            result.bits = 0;
                        }
                        continue;
                    }
                    b'^' => {
                        pos += 1;
                        let v = self.parse_val(input, pos, PREC_PLUS);
                        result.val = ((result.val as i64) ^ (v.val as i64)) as f64;
                        pos = v.pos_after;
                        if result.bits > 0 && (v.bits <= 0 || v.bits > result.bits) {
                            result.bits = v.bits;
                        }
                        continue;
                    }
                    _ => {}
                }
            }
            if prec < PREC_COLON && next == b':' {
                pos += 1;
                let v = self.parse_val(input, pos, PREC_COLON);
                result.bits = v.val as i64;
                pos = v.pos_after;
                if *input.get(pos).unwrap_or(&0) == b':' {
                    pos += 1;
                    let v2 = self.parse_val(input, pos, PREC_COLON);
                    result.val = (result.val as i64 >> v2.val as i64) as f64;
                    pos = v2.pos_after;
                }
                if result.bits < 0 {
                    result.bits = -result.bits;
                    result.val = (reverse32(result.val as u32) >> (32 - result.bits as u32)) as f64;
                }
                result.val = (result.val as i64 & mask(result.bits as u32)) as f64;
                continue;
            }
            break;
        }
        result.pos_after = pos;
        result
    }

    /// Interprets one form/pattern string (the engine's `genHex`),
    /// appending the rendered intervals to `hex`. Returns the marker the
    /// C++ version returns (the hex length at a `;` section boundary, -1
    /// when the form ends without one); the single-frame output stops at
    /// the first mid-form `;`.
    fn gen_hex_pattern(&mut self, pattern: &str) -> i32 {
        let bytes = pattern.as_bytes();
        let mut pos = 0usize;
        let mut result: i32 = -1;
        if pos < bytes.len() && bytes[pos] == b';' {
            // Empty single section: everything after is the (only) frame.
            result = 0;
            pos += 1;
        }
        while pos < bytes.len() {
            match bytes[pos] {
                b'*' => {
                    let pat = if result >= 0 {
                        self.r_prefix.clone().or_else(|| self.prefix.clone())
                    } else {
                        self.prefix.clone()
                    };
                    if let Some(pat) = pat {
                        self.gen_hex_pattern(&pat);
                    }
                    pos += 1;
                }
                b'_' => {
                    let pat = if result >= 0 {
                        self.r_suffix.clone().or_else(|| self.suffix.clone())
                    } else {
                        self.suffix.clone()
                    };
                    if let Some(pat) = pat {
                        self.gen_hex_pattern(&pat);
                    }
                    pos += 1;
                    if self.cumulative < self.message_time {
                        self.gen_hex_float(self.cumulative - self.message_time);
                    }
                }
                b'^' => {
                    pos += 1;
                    let mut val = self.parse_val(bytes, pos, 0);
                    pos = val.pos_after;
                    if val.bits == 0 {
                        val.val *= self.time_base;
                    }
                    if self.cumulative < val.val {
                        self.gen_hex_float(self.cumulative - val.val);
                    }
                }
                _ => {
                    let mut val = self.parse_val(bytes, pos, 0);
                    pos = val.pos_after;
                    if val.bits == 0 {
                        val.val *= self.time_base;
                    }
                    if val.bits <= 0 {
                        self.gen_hex_float(val.val);
                    } else {
                        let mut number = val.val as i64;
                        if self.msb {
                            number = (reverse32(number as u32) >> (32 - val.bits as u32)) as i64;
                        }
                        let mut bits = val.bits;
                        while bits - 1 >= 0 {
                            bits -= 1;
                            if self.msb {
                                self.pending_bits = (self.pending_bits << 1) + (number & 1);
                                if self.pending_bits & self.bit_group != 0 {
                                    self.gen_hex_digit(self.pending_bits - self.bit_group);
                                    self.pending_bits = 1;
                                }
                            } else {
                                self.pending_bits =
                                    (self.pending_bits >> 1) + (number & 1) * self.bit_group;
                                if self.pending_bits & 1 != 0 {
                                    self.gen_hex_digit(self.pending_bits >> 1);
                                    self.pending_bits = self.bit_group;
                                }
                            }
                            number >>= 1;
                        }
                    }
                }
            }
            let next = *bytes.get(pos).unwrap_or(&0);
            if next == b';' {
                // Section boundary: the single frame is complete — stop
                // before the repeat section (and its padding). Forms whose
                // leading `;` was consumed above carry no further `;`.
                break;
            } else if next != b',' {
                break;
            }
            pos += 1;
        }
        result
    }

    /// Renders one hex digit's bit pattern (a pattern string is itself a
    /// mini form: e.g. NEC's `1` is `1,-3` — mark, long space).
    fn gen_hex_digit(&mut self, index: i64) {
        if index < 0 || index >= 16 {
            return;
        }
        if let Some(pattern) = self.digits[index as usize].clone() {
            self.gen_hex_pattern(&pattern);
        }
    }

    /// Appends one interval: positive = mark, negative = space. Consecutive
    /// intervals of the same type merge into the previous entry — the
    /// waveform model of the engine (two marks in a row are one mark).
    fn gen_hex_float(&mut self, number: f64) {
        if number == 0.0 {
            return;
        }
        let n_hex = self.hex.len();
        if number > 0.0 {
            self.cumulative += number;
            if n_hex & 1 == 1 {
                // Last entry is a mark: extend it.
                self.hex[n_hex - 1] += number;
            } else {
                self.hex.push(number);
            }
        } else if n_hex > 0 {
            self.cumulative -= number;
            if n_hex & 1 == 1 {
                // Last entry is a mark: start a space.
                self.hex.push(-number);
            } else {
                // Last entry is a space: extend it.
                self.hex[n_hex - 1] -= number;
            }
        }
    }

    /// Renders the single-frame signal for one code, the way the engine's
    /// `writeHex` sets the letter values (D/S from the row, F from the row,
    /// N from the function range's second slot — -1 for the common
    /// `min..max` form). Returns the comma-separated µs durations.
    fn render(&mut self, device: i32, subdevice: i32, function: i32) -> Option<String> {
        self.value[('D' as u8 - b'A') as usize] = device as i64;
        self.value[('S' as u8 - b'A') as usize] = subdevice as i64;
        self.value[('F' as u8 - b'A') as usize] = function as i64;
        self.value[('N' as u8 - b'A') as usize] = self.functions[1] as i64;
        self.hex.clear();
        self.cumulative = 0.0;
        self.pending_bits = if self.msb { 1 } else { self.bit_group };
        let form = self.form.clone()?;
        self.gen_hex_pattern(&form);
        if self.hex.is_empty() {
            return None;
        }
        let parts: Vec<String> = self
            .hex
            .iter()
            .map(|v| format!("{}", v.round() as i64))
            .collect();
        Some(parts.join(","))
    }
}

/// The parsed protocol descriptions of one import run, rendered lazily per
/// row. Parsing happens once per import; the map is small (62 files).
pub struct Timings {
    protocols: HashMap<&'static str, Irp>,
}

impl Timings {
    pub fn new() -> Self {
        let mut protocols = HashMap::new();
        for (key, contents) in PROTOCOL_FILES {
            if let Some(irp) = Irp::parse(contents) {
                protocols.insert(*key, irp);
            }
        }
        Self { protocols }
    }

    /// The rendered signal for one irdb row, or `None` when the protocol
    /// has no bundled description (the column stays NULL).
    pub fn render(
        &mut self,
        protocol: &str,
        device: i32,
        subdevice: i32,
        function: i32,
    ) -> Option<String> {
        let key = protocol_key(protocol)?;
        let irp = self.protocols.get_mut(key)?;
        irp.render(device, subdevice, function)
    }
}

/// Lower n bits set (the engine's mask table).
fn mask(bits: u32) -> i64 {
    if bits >= 63 {
        -1
    } else {
        (1i64 << bits) - 1
    }
}

/// 32-bit bit reversal (the engine's `reverse`).
fn reverse32(number: u32) -> u32 {
    let mut n = number;
    n = ((n & 0x5555_5555) << 1) + ((n >> 1) & 0x5555_5555);
    n = ((n & 0x3333_3333) << 2) + ((n >> 2) & 0x3333_3333);
    n = ((n & 0x0F0F_0F0F) << 4) + ((n >> 4) & 0x0F0F_0F0F);
    n = ((n & 0x00FF_00FF) << 8) + ((n >> 8) & 0x00FF_00FF);
    (n >> 16) + (n << 16)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render_values(protocol: &str, device: i32, subdevice: i32, function: i32) -> Vec<i64> {
        let mut timings = Timings::new();
        let rendered = timings
            .render(protocol, device, subdevice, function)
            .unwrap_or_else(|| panic!("{protocol} renders"));
        rendered
            .split(',')
            .map(|v| v.parse().expect("integer µs durations"))
            .collect()
    }

    /// The nec1.irp frame for D=4, F=0: the classic 32-bit NEC word
    /// (addr, ~addr, cmd, ~cmd) after the 9024/4512 leader. Hand-computed
    /// from the file's timings (TimeBase=564, One=1,-3, Zero=1,-1,
    /// Prefix=16,-8, Suffix=1,-78, Default S=~D — the row's subdevice is
    /// shadowed by the ~D default, hence S=64 in the call below is
    /// irrelevant).
    #[test]
    fn nec_frame_matches_hand_computation() {
        let values = render_values("NEC", 4, 64, 0);
        let mut expected: Vec<i64> = vec![9024, 4512];
        // D=4 LSB-first (0,0,1,0,0,0,0,0), S=~4&0xFF=251 LSB-first
        // (1,1,0,1,1,1,1,1), F=0 (eight zeros), ~F=255 (eight ones).
        let bits = [
            0, 0, 1, 0, 0, 0, 0, 0, // D=4
            1, 1, 0, 1, 1, 1, 1, 1, // S=251
            0, 0, 0, 0, 0, 0, 0, 0, // F=0
            1, 1, 1, 1, 1, 1, 1, 1, // ~F=255
        ];
        for bit in bits {
            expected.push(564);
            expected.push(if bit == 1 { 1692 } else { 564 });
        }
        expected.push(564);
        expected.push(43992);
        assert_eq!(values, expected);
    }

    /// A second NEC word exercising different bit positions (D=1, F=1):
    /// S is again ~D (=254), ~F is 254.
    #[test]
    fn nec_second_word() {
        let values = render_values("NEC1", 1, 0, 1);
        let mut expected: Vec<i64> = vec![9024, 4512];
        let bits = [
            1, 0, 0, 0, 0, 0, 0, 0, // D=1
            0, 1, 1, 1, 1, 1, 1, 1, // S=254
            1, 0, 0, 0, 0, 0, 0, 0, // F=1
            0, 1, 1, 1, 1, 1, 1, 1, // ~F=254
        ];
        for bit in bits {
            expected.push(564);
            expected.push(if bit == 1 { 1692 } else { 564 });
        }
        expected.push(564);
        expected.push(43992);
        assert_eq!(values, expected);
    }

    #[test]
    fn unmapped_protocol_renders_nothing() {
        let mut timings = Timings::new();
        assert!(timings.render("Kathrein", 1, 2, 3).is_none());
    }

    /// Every mapped name must find a parseable description — this doubles
    /// as the check that the bundled files all parse.
    #[test]
    fn common_protocols_render() {
        for protocol in [
            "NEC", "NEC1", "NEC2", "NEC1-y1", "NECx1", "NECx2", "Tivo unit=3", "RC5", "RC5-7F",
            "RC6-6-20", "MCE", "JVC", "JVC{2}", "Sony12", "Sony15", "Sony20", "Panasonic",
            "Panasonic2", "Panasonic_Old", "Denon", "Denon-K", "Pioneer", "Mitsubishi", "Aiwa",
            "Sharp", "SharpDVD", "Fujitsu", "G.I.Cable", "G.I.4DTV", "DirecTV", "Dish_Network",
            "RECS80", "Nokia32", "Proton", "RCA", "XMP-1", "Dgtec", "Thomson", "Samsung20",
            "Samsung36", "Emerson", "Blaupunkt", "F12", "Jerrold", "StreamZap", "Lumagen",
            "Teac-K",
        ] {
            let mut timings = Timings::new();
            assert!(
                timings.render(protocol, 1, 0, 3).is_some(),
                "{protocol} renders"
            );
        }
    }

    /// RC5 renders as manchester on its 889µs time base: every interval is
    /// a whole multiple (consecutive marks merge, so the count is below
    /// the naive 2-per-bit).
    /// Coverage check against a real irdb tarball (not part of the repo):
    /// `cargo test -- --ignored --nocapture real_tarball` with the
    /// tarball path in IRDB_TARBALL. Reports the rendered share and the
    /// most common protocols without a bundled description.
    #[test]
    #[ignore]
    fn real_tarball_coverage() {
        let path =
            std::env::var("IRDB_TARBALL").unwrap_or_else(|_| "/tmp/opencode/irdb.tar.gz".to_string());
        let tarball = std::fs::read(&path).expect("tarball readable");
        let codes = super::super::collect_codes(&tarball).expect("codes parse");
        let mut timings = Timings::new();
        let mut rendered = 0usize;
        let mut unmapped: std::collections::BTreeMap<&str, usize> = Default::default();
        for code in &codes {
            match timings.render(&code.protocol, code.device, code.subdevice, code.function) {
                Some(_) => rendered += 1,
                None => *unmapped.entry(code.protocol.as_str()).or_default() += 1,
            }
        }
        println!(
            "rendered {rendered} of {} rows ({:.1}%)",
            codes.len(),
            100.0 * rendered as f64 / codes.len() as f64
        );
        let mut unmapped: Vec<(&str, usize)> = unmapped.into_iter().collect();
        unmapped.sort_by(|a, b| b.1.cmp(&a.1));
        for (protocol, count) in unmapped.iter().take(25) {
            println!("  unmapped: {protocol} ({count})");
        }
    }

    #[test]
    fn rc5_frame_is_manchester_on_the_time_base() {
        let values = render_values("RC5", 5, -1, 0);
        assert!(values.len() >= 10, "RC5 frame has content: {}", values.len());
        for v in values {
            assert_eq!(v % 889, 0, "RC5 intervals are time-base multiples");
        }
    }

    /// The Sony12.IRP frame for D=1, F=3: the 2400/600 leader, then the
    /// 7-bit command LSB-first (1,1,0,0,0,0,0) and the 5-bit device
    /// LSB-first (1,0,0,0,0), with One=2,-1 (1200/600) and Zero=1,-1
    /// (600/600) on the 600µs time base.
    #[test]
    fn sony_frame_matches_hand_computation() {
        let values = render_values("Sony12", 1, -1, 3);
        let mut expected: Vec<i64> = vec![2400, 600];
        let bits = [
            // F:7 = 3 LSB-first
            1, 1, 0, 0, 0, 0, 0,
            // D:5 = 1 LSB-first
            1, 0, 0, 0, 0,
        ];
        for bit in bits {
            expected.push(if bit == 1 { 1200 } else { 600 });
            expected.push(600);
        }
        assert_eq!(values, expected);
    }
}