//! `matter.stringify` with an own `__proto__` key in the data: gray-matter's `Object.assign`
//! sends it through the setter, so an object there becomes the merged object's prototype.
//! Expected values recorded from gray-matter 4.0.3 under Node.

use frontmatter_rs::{JsValue, stringify};

fn data(proto: JsValue) -> JsValue {
    JsValue::Object(vec![
        ("a".into(), JsValue::Number(1.0)),
        ("__proto__".into(), proto),
    ])
}

fn error(content: &str, proto: JsValue) -> (String, String) {
    let e = stringify(content, &data(proto)).expect_err("throws");
    (e.name().to_owned(), e.message().to_owned())
}

const JSON_CONTENT: &str = "---json\n{\"b\": 2}\n---\nbody\n";

#[test]
fn a_date_or_buffer_prototype_throws_in_the_dumper() {
    let iso = "Method Date.prototype.toISOString called on incompatible receiver [object Object]";
    let len =
        "Method get TypedArray.prototype.length called on incompatible receiver [object Object]";
    assert_eq!(
        error("body\n", JsValue::Date(0.0)),
        ("TypeError".into(), iso.into())
    );
    assert_eq!(
        error("body\n", JsValue::Buffer(b"hi".to_vec())),
        ("TypeError".into(), len.into())
    );
    assert_eq!(
        error(JSON_CONTENT, JsValue::Date(0.0)),
        ("TypeError".into(), "this is not a Date object.".into())
    );
    assert_eq!(
        error(JSON_CONTENT, JsValue::Buffer(b"hi".to_vec())),
        ("TypeError".into(), len.into())
    );
}

#[test]
fn any_other_prototype_only_drops_the_key() {
    for proto in [
        JsValue::Object(vec![("x".into(), JsValue::Number(1.0))]),
        JsValue::Null,
        JsValue::Number(3.0),
    ] {
        assert_eq!(
            stringify("body\n", &data(proto)).unwrap(),
            "---\na: 1\n---\nbody\n"
        );
    }
    // The last assignment wins: a Date set by the content's frontmatter, then replaced.
    let content = "---\n\"__proto__\": 2024-03-01\n---\nbody\n";
    assert_eq!(
        stringify(content, &data(JsValue::Array(vec![JsValue::Number(1.0)]))).unwrap(),
        "---\na: 1\n---\nbody\n"
    );
}
