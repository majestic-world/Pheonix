/// Render two reported versions as a unified diff body. Equal leading/trailing
/// lines stay context, without a quadratic line comparison on large snapshots.
pub(super) fn versions(old: &str, new: &str) -> String {
    let prefix: usize = old.split_inclusive('\n').zip(new.split_inclusive('\n'))
        .take_while(|(a, b)| a == b).map(|(line, _)| line.len()).sum();
    let (old_tail, new_tail) = (&old[prefix..], &new[prefix..]);
    let suffix: usize = old_tail.split_inclusive('\n').rev().zip(new_tail.split_inclusive('\n').rev())
        .take_while(|(a, b)| a == b).map(|(line, _)| line.len()).sum();
    let mut body = String::new();
    for (mark, source) in [
        (' ', &old[..prefix]),
        ('-', &old_tail[..old_tail.len() - suffix]),
        ('+', &new_tail[..new_tail.len() - suffix]),
        (' ', &new_tail[new_tail.len() - suffix..]),
    ] {
        for line in source.split_inclusive('\n') {
            if !body.is_empty() && !body.ends_with('\n') {
                body.push('\n');
            }
            body.push(mark);
            body.push_str(line);
        }
    }
    body
}
