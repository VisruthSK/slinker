use super::*;

#[test]
fn only_addresses_temporary_paths_and_elapsed_times_are_ignored() {
    let library = Path::new("/work/original");
    let clean = |text: &str| normalize(text, library);
    assert_eq!(
        clean("<environment: 0x55d1c2a3b4c8>"),
        "<environment: address>"
    );
    assert_eq!(clean("0x55d1c2a3b4c8"), "0x55d1c2a3b4c8");
    let temporary = clean("/tmp/RtmpAb12Cd/file1a2b3c4d5e6f.txt");
    assert_eq!(temporary, clean("/tmp/RtmpZz98Yx/file99887766aabb.txt"));
    assert_ne!(temporary, clean("/tmp/RtmpAb12Cd/file1a2b3c4d5e6f.csv"));
    assert_ne!(
        temporary,
        clean("/tmp/RtmpAb12Cd/data/file1a2b3c4d5e6f.txt")
    );
    assert_eq!(clean("/work/original/pkg/R"), "<library>/pkg/R");
    assert_eq!(
        clean("Time difference of 0.2 secs"),
        "Time difference of <elapsed>"
    );
    assert_eq!(clean("waited 5 secs"), "waited 5 secs");
}

#[test]
fn only_complete_lines_of_an_unfinished_record_are_read() {
    let record = |fields: &[&str]| fields.iter().map(|field| (*field).to_owned()).collect();
    assert_eq!(decode(""), (Vec::new(), false));
    assert_eq!(decode("end"), (Vec::new(), false));
    assert_eq!(
        decode("testthat\nexpectation\tte"),
        (vec![record(&["testthat"])], false)
    );
    assert_eq!(
        decode("error\ta\\tb\\n\\\\n\nend\n"),
        (vec![record(&["error", "a\tb\n\\n"])], true)
    );
}
