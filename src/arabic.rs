//! Minimal Arabic shaping: joins the letters and returns the text in visual (right-to-left) order,
//! because the UI library draws text left to right without shaping.

/// (isolated form, joins the following letter)
fn letter(c: char) -> Option<(u32, bool)> {
    Some(match c {
        'ء' => (0xFE80, false), 'آ' => (0xFE81, false), 'أ' => (0xFE83, false), 'ؤ' => (0xFE85, false),
        'إ' => (0xFE87, false), 'ئ' => (0xFE89, true), 'ا' => (0xFE8D, false), 'ب' => (0xFE8F, true),
        'ة' => (0xFE93, false), 'ت' => (0xFE95, true), 'ث' => (0xFE99, true), 'ج' => (0xFE9D, true),
        'ح' => (0xFEA1, true), 'خ' => (0xFEA5, true), 'د' => (0xFEA9, false), 'ذ' => (0xFEAB, false),
        'ر' => (0xFEAD, false), 'ز' => (0xFEAF, false), 'س' => (0xFEB1, true), 'ش' => (0xFEB5, true),
        'ص' => (0xFEB9, true), 'ض' => (0xFEBD, true), 'ط' => (0xFEC1, true), 'ظ' => (0xFEC5, true),
        'ع' => (0xFEC9, true), 'غ' => (0xFECD, true), 'ف' => (0xFED1, true), 'ق' => (0xFED5, true),
        'ك' => (0xFED9, true), 'ل' => (0xFEDD, true), 'م' => (0xFEE1, true), 'ن' => (0xFEE5, true),
        'ه' => (0xFEE9, true), 'و' => (0xFEED, false), 'ى' => (0xFEEF, false), 'ي' => (0xFEF1, true),
        _ => return None,
    })
}

fn lam_alef(c: char) -> Option<u32> {
    match c {
        'آ' => Some(0xFEF5),
        'أ' => Some(0xFEF7),
        'إ' => Some(0xFEF9),
        'ا' => Some(0xFEFB),
        _ => None,
    }
}

pub fn shape(s: &str) -> String {
    if !s.chars().any(|c| letter(c).is_some()) {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    // Each token is either a plain character or an Arabic letter (isolated code, joins next).
    let mut tokens: Vec<(char, Option<(u32, bool)>)> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match (c, chars.get(i + 1).and_then(|n| lam_alef(*n))) {
            ('ل', Some(code)) => {
                tokens.push((c, Some((code, false))));
                i += 2;
            }
            _ => {
                tokens.push((c, letter(c)));
                i += 1;
            }
        }
    }
    let mut out: Vec<char> = Vec::with_capacity(tokens.len());
    for (k, (c, form)) in tokens.iter().enumerate() {
        let Some((iso, joins_next)) = form else {
            out.push(*c);
            continue;
        };
        let from_prev = k > 0 && tokens[k - 1].1.map_or(false, |f| f.1) && *iso != 0xFE80;
        let to_next = *joins_next && tokens.get(k + 1).map_or(false, |t| t.1.map_or(false, |f| f.0 != 0xFE80));
        let offset = match (from_prev, to_next) {
            (false, false) => 0,
            (true, false) => 1,
            (false, true) => 2,
            (true, true) => 3,
        };
        out.push(char::from_u32(iso + offset).unwrap_or(*c));
    }
    // Visual order: reverse everything, then restore left-to-right runs (digits, Latin words).
    out.reverse();
    let mut i = 0;
    while i < out.len() {
        if out[i].is_ascii_alphanumeric() {
            let start = i;
            while i < out.len() && out[i].is_ascii_alphanumeric() {
                i += 1;
            }
            out[start..i].reverse();
        } else {
            i += 1;
        }
    }
    out.into_iter().collect()
}
