use spook_svg::parse_path;
use spook_text::OutlineCommand::{self, *};

#[test]
fn commands_and_shorthand() {
    assert_eq!(
        parse_path("M1 2l3,4 1-1H9v1zm1 1L0 0"),
        [
            Move([1.0, 2.0]),
            Line([4.0, 6.0]),
            Line([5.0, 5.0]),
            Line([9.0, 5.0]),
            Line([9.0, 6.0]),
            Close,
            Move([2.0, 3.0]),
            Line([0.0, 0.0]),
        ]
    );
    assert_eq!(parse_path("M.5.5-1"), [Move([0.5, 0.5])]);
    assert_eq!(parse_path("M0 0C0 1 1 1 1 0S2-1 2 0")[2], Cubic([1.0, -1.0], [2.0, -1.0], [2.0, 0.0]));
}

#[test]
fn errors_keep_what_came_before() {
    assert_eq!(parse_path("M1 1 L2 2 L oops"), [Move([1.0, 1.0]), Line([2.0, 2.0])]);
    assert_eq!(parse_path("L1 1"), []);
    assert_eq!(parse_path(""), []);
}

#[test]
fn arcs_end_where_they_should() {
    for data in ["M0 0A5 5 0 0 1 10 0", "M0 0a5 5 0 1010 0", "M0 0A1 1 30 1 0 10 0"] {
        let path: Vec<OutlineCommand> = parse_path(data);
        let Some(Cubic(_, _, [x, y])) = path.last() else { panic!("no curve in {data}") };
        assert!((x - 10.0).abs() < 1e-3 && y.abs() < 1e-3, "{data} ends at {x},{y}");
    }
}
