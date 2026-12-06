use std::fmt::Write;

fn group_thousands(text: &mut String, start: usize, mut end: usize) {
    while end - start > 3 {
        end -= 3;
        text.insert(end, '.');
    }
}

fn number(text: &mut String, n: u64) {
    let start = text.len();
    let _ = write!(text, "{n}");
    let end = text.len();
    group_thousands(text, start, end);
}

pub(super) fn context(used: Option<u64>, size: Option<u64>) -> String {
    let mut text = String::new();
    let count = match (used, size) {
        (Some(used), Some(size)) => {
            number(&mut text, used);
            text.push_str(" / ");
            size
        }
        (Some(used), None) => {
            text.push_str("Contexto em uso: ");
            used
        }
        (None, Some(size)) => {
            text.push_str("Janela de contexto: ");
            size
        }
        (None, None) => return text,
    };
    number(&mut text, count);
    text.push_str(if count == 1 { " token" } else { " tokens" });
    text
}

pub(super) fn metric(text: &mut String, label: &str, count: Option<u64>) {
    if let Some(n) = count {
        if text.is_empty() {
            text.push_str("Tokens");
        }
        let _ = write!(text, " · {label}: ");
        number(text, n);
    }
}

pub(super) fn cost(text: &mut String, amount: Option<f64>, currency: Option<&str>) {
    let (Some(amount), Some(unit)) = (amount, currency.filter(|unit| !unit.is_empty())) else {
        return;
    };
    if !text.is_empty() {
        text.push_str(" · ");
    }
    let mut magnitude = amount.abs();
    if magnitude != 0.0 && magnitude < 0.0001 {
        text.push_str(if amount > 0.0 { "< " } else { "> " });
        magnitude = 0.0001;
    }
    if amount < 0.0 {
        text.push('-');
    }
    text.push_str(match unit {
        "USD" => "US$",
        "BRL" => "R$",
        "EUR" => "€",
        other => other,
    });
    text.push(' ');
    let precision = if magnitude >= 1.0 { 2 } else { 4 };
    let start = text.len();
    let _ = write!(text, "{magnitude:.precision$}");
    let point = text.len() - precision - 1;
    text.replace_range(point..point + 1, ",");
    while text.len() > point + 3 && text.ends_with('0') {
        text.pop();
    }
    group_thousands(text, start, point);
}
