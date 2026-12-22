mod common;

use speaker_cal::fit::{MAX_INPUT, parse};

fn rows(count: usize, separator: &str) -> String {
    (0..count)
        .map(|n| format!("{}{separator}{}\n", 100 + n * 10, 70 + n % 3))
        .collect()
}

#[test]
fn every_separator_is_read() {
    for separator in [",", ";", "\t", " ", "  ", " , ", ";\t"] {
        let points = parse(rows(20, separator).as_bytes()).unwrap();
        assert_eq!(points.len(), 20, "{separator:?}");
        assert_eq!(points.first(), Some(&(100.0, 70.0)));
    }
}

#[test]
fn headers_comments_and_extra_columns_are_skipped() {
    let text = format!(
        "\u{feff}* Measurement: test\n# note\nFreq(Hz)\tSPL(dB)\tPhase(degrees)\n\n{}",
        (0..20)
            .map(|n| format!("{} 7{} 12.5\n* inside\n", 100 + n * 10, n % 5))
            .collect::<String>()
    );
    let points = parse(text.as_bytes()).unwrap();
    assert_eq!(points.len(), 20);
}

#[test]
fn bad_rows_name_their_line() {
    let good = rows(20, ",");
    let cases = [
        ("1,2\n100,abc\n", "line 2"),
        ("100,70\nxyz,71\n", "line 2"),
        ("100,70\n110\n", "line 2"),
        ("100,70\n110,nan\n", "line 2"),
        ("100,70\n110,inf\n", "line 2"),
        ("100,70\n110,1e300\n", "line 2"),
        ("100,-300.1\n", "line 1"),
        ("100,70\ninf,70\n", "line 2"),
        ("100,70\n100,71\n", "line 2"),
        ("100,70\n90,71\n", "line 2"),
        ("-5,70\n", "line 1"),
        ("0,70\n", "line 1"),
        ("Freq,SPL\nFreq,SPL\n", "line 2"),
        ("100,70\nFreq,SPL\n", "line 2"),
    ];
    for (head, line) in cases {
        let error = parse(format!("{head}{good}").as_bytes()).unwrap_err();
        assert!(error.contains(line), "{head:?}: {error}");
    }
}

#[test]
fn too_few_points_and_big_files_are_errors() {
    assert!(parse(rows(15, ",").as_bytes()).is_err());
    assert!(parse(rows(16, ",").as_bytes()).is_ok());
    assert!(parse(b"").is_err());
    let big = vec![b'*'; MAX_INPUT + 1];
    assert!(parse(&big).unwrap_err().contains("4 MiB"));
    assert!(parse(&[0xff, 0xfe, 0x00]).is_err());
}
