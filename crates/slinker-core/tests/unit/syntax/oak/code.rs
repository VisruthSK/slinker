use super::*;

fn described(code: &Code) -> String {
    match code {
        Code::Null => "NULL".into(),
        Code::Logical(value) => format!("{value:?}"),
        Code::Integer(value) => format!("{value:?}L"),
        Code::Double(value) if value.is_missing() => "NA_real_".into(),
        Code::Double(value) => format!("{}", value.value()),
        Code::Character(Some(text)) => format!("{:?}", text.as_str()),
        Code::Character(None) => "NA_character_".into(),
        Code::Name(name) => name.to_string(),
        Code::Function(function) => format!(
            "function({}) {}",
            function
                .parameters
                .iter()
                .map(|parameter| match &parameter.default {
                    Some(default) => format!("{} = {}", parameter.name, described(default)),
                    None => parameter.name.to_string(),
                })
                .collect::<Vec<_>>()
                .join(", "),
            described(&function.body)
        ),
        Code::Call(call) => format!(
            "{}[{}]",
            described(&call.function),
            call.arguments
                .iter()
                .map(|argument| {
                    let value = argument.value.as_ref().map_or("<empty>".into(), described);
                    match &argument.name {
                        Some(name) => format!("{name} = {value}"),
                        None => value,
                    }
                })
                .collect::<Vec<_>>()
                .join("; ")
        ),
    }
}

#[test]
fn code_has_the_parts_r_parses() {
    for (text, parts) in [
        ("f(x,)", "f[x; <empty>]"),
        ("f(,)", "f[<empty>; <empty>]"),
        ("f()", "f[]"),
        ("x[1,]", "[[x; 1; <empty>]"),
        ("x[,1]", "[[x; <empty>; 1]"),
        ("x[]", "[[x; <empty>]"),
        ("x[[1]]", "[[[x; 1]"),
        (
            "x[,,drop=FALSE]",
            "[[x; <empty>; <empty>; drop = Some(false)]",
        ),
        ("a -> b", "<-[b; a]"),
        ("a ->> b", "<<-[b; a]"),
        ("a |> f(y)", "f[a; y]"),
        ("2**3", "^[2; 3]"),
        ("\"f\"(1)", "f[1]"),
        ("a$\"b\"", "$[a; \"b\"]"),
        ("p::f(1)", "::[p; f][1]"),
        ("-1L", "-[Some(1)L]"),
        ("0x10L", "Some(16)L"),
        ("1e3L", "Some(1000)L"),
        ("if (a) b else c", "if[a; b; c]"),
        ("for (i in x) next", "for[i; x; next[]]"),
        ("{ a; (b) }", "{[a; ([b]]"),
        ("\\(x, y = 1) x", "function(x, y = 1) x"),
        ("NA_character_", "NA_character_"),
    ] {
        let code = read_code(SourceId(0), text).unwrap();
        assert_eq!(code.len(), 1, "{text}");
        assert_eq!(described(&code[0]), parts, "{text}");
    }
}

#[test]
fn code_that_cannot_be_read_exactly_is_refused() {
    for text in ["1i", "a |> f(x = _)", "0x1.8p3", "f("] {
        assert!(read_code(SourceId(0), text).is_err(), "{text}");
    }
}
