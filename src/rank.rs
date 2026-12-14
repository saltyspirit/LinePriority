const MAX_ORDINAL: i128 = f64::MAX.to_bits() as i128;

fn ordinal(rank: f64) -> i128 {
    let magnitude = rank.abs().to_bits() as i128;
    if rank.is_sign_negative() {
        -magnitude
    } else {
        magnitude
    }
}

fn from_ordinal(value: i128) -> f64 {
    let sign = if value < 0 { 1_u64 << 63 } else { 0 };
    f64::from_bits(value.unsigned_abs() as u64 | sign)
}

pub(crate) fn ranks(current: &[f64]) -> Vec<f64> {
    // Subtracting the target index from each float's ordinal makes a subsequence
    // retainable only if there are enough distinct floats between every pair.
    let mut tails = Vec::new();
    let mut previous = vec![None; current.len()];
    let max_key = MAX_ORDINAL - current.len().saturating_sub(1) as i128;
    for (i, &rank) in current.iter().enumerate() {
        let key = ordinal(rank) - i as i128;
        if !(-MAX_ORDINAL..=max_key).contains(&key) {
            continue;
        }
        let length = tails.partition_point(|&(tail, _)| tail <= key);
        previous[i] = length.checked_sub(1).map(|j| tails[j].1);
        if length == tails.len() {
            tails.push((key, i));
        } else {
            tails[length] = (key, i);
        }
    }

    let mut anchors = Vec::with_capacity(tails.len());
    let mut next = tails.last().map(|&(_, i)| i);
    while let Some(i) = next {
        anchors.push(i);
        next = previous[i];
    }

    let mut result = current.to_vec();
    let mut left = None;
    for right in anchors.into_iter().rev().map(Some).chain([None]) {
        let start = left.map_or(0, |i| i + 1);
        let end = right.unwrap_or(current.len());
        let mut min = left.map_or(-MAX_ORDINAL, |i| ordinal(current[i]) + 1);
        for (i, rank) in result.iter_mut().enumerate().take(end).skip(start) {
            let max = right.map_or(MAX_ORDINAL - (end - 1 - i) as i128, |j| {
                ordinal(current[j]) - (j - i) as i128
            });
            let spaced = match (left, right) {
                (Some(a), Some(b)) => {
                    let fraction = (i - a) as f64 / (b - a) as f64;
                    current[a] * (1.0 - fraction) + current[b] * fraction
                }
                (Some(a), None) => current[a] + 1024.0 * (i - a) as f64,
                (None, Some(b)) => current[b] - 1024.0 * (b - i) as f64,
                (None, None) => 1024.0 * i as f64,
            };
            // Clamp the candidate to a representable slot and leave room for the rest.
            let slot = ordinal(spaced.clamp(f64::MIN, f64::MAX)).clamp(min, max);
            *rank = from_ordinal(slot);
            min = slot + 1;
        }
        left = right;
    }
    result
}
