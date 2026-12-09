use serde_json::{Value as Json, json};

use super::*;

fn vars() -> Vars {
    json!({
        "x": 7, "y": 2.5, "name": "Ada", "flag": true, "nothing": null,
        "list": [3, 1, 2],
        "Applicant Age": 20,
        "Student's name": "Bo",
        "order": {
            "id": "o-1",
            "lines": [{ "sku": "a", "price": 10, "qty": 2 }, { "sku": "b", "price": 2.5, "qty": 4 }],
            "customer": { "name": "Bo", "home town": "Oslo" }
        },
        "due": "2026-12-24"
    })
    .as_object()
    .unwrap()
    .clone()
}

fn value(text: &str) -> Json {
    evaluate(text, &vars()).unwrap_or_else(|e| panic!("{text}: {e}"))
}

#[test]
fn arithmetic_comparison_and_logic() {
    for (text, expected) in [
        ("1 + 2 * 3", json!(7)),
        ("(1 + 2) * 3", json!(9)),
        ("2 ** 3 ** 2", json!(64)),
        ("-2 ** 2", json!(4)),
        ("10 / 4", json!(2.5)),
        ("1 / 0", json!(null)),
        ("0.1 + 0.2 = 0.3", json!(true)),
        ("\"a\" + \"b\"", json!("ab")),
        ("\"a\" + 1", json!(null)),
        ("x > 5 and y < 3", json!(true)),
        ("x = \"7\"", json!(null)),
        ("nothing = null", json!(true)),
        ("missing = null", json!(true)),
        ("x between 1 and 10", json!(true)),
        ("x in [1..7)", json!(false)),
        ("x in (1, 7, 9)", json!(true)),
        ("x in (< 5, > 6)", json!(true)),
        ("true and null", json!(null)),
        ("false and null", json!(false)),
        ("true or null", json!(true)),
        ("false or null", json!(null)),
        ("not(null)", json!(null)),
        ("if x > 5 then \"big\" else \"small\"", json!("big")),
        ("if nothing then 1 else 2", json!(2)),
        ("= x + 1", json!(8)),
        ("1 + /* one */ 1 // two", json!(2)),
    ] {
        assert_eq!(value(text), expected, "{text}");
    }
}

#[test]
fn names_lists_and_contexts() {
    for (text, expected) in [
        ("Applicant Age >= 18", json!(true)),
        ("Student's name", json!("Bo")),
        ("order.customer.home town", json!("Oslo")),
        ("order.lines.price", json!([10, 2.5])),
        ("order.lines[price > 5].sku", json!(["a"])),
        ("order.lines[1].sku", json!("a")),
        ("list[1]", json!(3)),
        ("list[-1]", json!(2)),
        ("list[0]", json!(null)),
        ("list[item > 1]", json!([3, 2])),
        ("x[1]", json!(7)),
        ("{a: 1, b: a + 1}.b", json!(2)),
        ("{\"a b\": 1}.a b", json!(1)),
        ("{full name: \"Ada L\", greeting: \"Hello \" + full name}.greeting", json!("Hello Ada L")),
        ("for i in 1..3 return i * i", json!([1, 4, 9])),
        ("for i in 3..1 return i", json!([3, 2, 1])),
        ("for a in [1, 2], b in [10, 20] return a + b", json!([11, 21, 12, 22])),
        ("for i in 1..4 return if i = 1 then 1 else i * partial[-1]", json!([1, 2, 6, 24])),
        ("sum(for line in order.lines return line.price * line.qty)", json!(30)),
        ("some a in list satisfies a > 2", json!(true)),
        ("every a in list satisfies a > 1", json!(false)),
        ("every a in [] satisfies a > 1", json!(true)),
        ("missing.deeper", json!(null)),
        ("list instance of list<number>", json!(true)),
        ("order instance of context<id: string>", json!(true)),
    ] {
        assert_eq!(value(text), expected, "{text}");
    }
}

#[test]
fn functions() {
    for (text, expected) in [
        ("(function(a, b) a + b)(1, 2)", json!(3)),
        ("{add: function(a, b) a - b, r: add(b: 1, a: 3)}.r", json!(2)),
        ("{f: function(n) if n <= 1 then 1 else n * f(n - 1), r: f(5)}.r", json!(120)),
        ("{f: function(n) f(n + 1), r: f(1)}.r", json!(null)),
        ("(function(a: number) a)(\"text\")", json!(null)),
        ("sort(list, function(a, b) a > b)", json!([3, 2, 1])),
        ("substring(string: \"foobar\", start position: 3)", json!("obar")),
        ("substring(\"foobar\", 3, 2)", json!("ob")),
        ("string length(\"héllo\")", json!(5)),
        ("upper case([\"a\"])", json!("A")),
        ("replace(\"0123456789\", \"(\\d{3})(\\d{3})(\\d{4})\", \"($1) $2-$3\")", json!("(012) 345-6789")),
        ("matches(\"FooBar\", \"^foo\", \"i\")", json!(true)),
        ("split(\"a;b;;c\", \";\")", json!(["a", "b", "", "c"])),
        ("string join([\"a\", \"b\"], \", \")", json!("a, b")),
        ("decimal(1/3, 2)", json!(0.33)),
        ("round half up(2.5, 0)", json!(3)),
        ("decimal(2.5, 0)", json!(2)),
        ("modulo(-12, 5)", json!(3)),
        ("number(\"1 000,5\", \" \", \",\")", json!(1000.5)),
        ("mean(list)", json!(2)),
        ("median([4, 1, 2, 3])", json!(2.5)),
        ("mode([6, 1, 9, 6, 1])", json!([1, 6])),
        ("distinct values([1, 2, 1])", json!([1, 2])),
        ("flatten([[1, [2]], 3])", json!([1, 2, 3])),
        ("insert before(list, 1, 0)", json!([0, 3, 1, 2])),
        ("list replace(list, 2, 9)", json!([3, 9, 2])),
        ("context put({a: 1}, \"b\", 2)", json!({ "a": 1, "b": 2 })),
        ("get entries({a: 1})", json!([{ "key": "a", "value": 1 }])),
        ("includes([1..10], 5)", json!(true)),
        ("before([1..5), [5..9])", json!(true)),
        ("unknown thing(1)", json!(null)),
        ("substring(wrong name: \"a\")", json!(null)),
    ] {
        assert_eq!(value(text), expected, "{text}");
    }
}

#[test]
fn dates_times_and_durations() {
    for (text, expected) in [
        ("date(due) - duration(\"P7D\")", json!("2026-12-17")),
        ("date(due) - date(\"2026-12-01\")", json!("P23D")),
        ("date(\"2020-02-29\") + duration(\"P1Y\")", json!("2021-02-28")),
        ("date(due).weekday", json!(4)),
        ("date(\"2026-02-30\")", json!(null)),
        ("date(2026, 12, 24) = date(due)", json!(true)),
        ("date(due) in [date(\"2026-12-01\")..date(\"2026-12-31\")]", json!(true)),
        ("due < date(\"2027-01-01\")", json!(null)),
        ("time(\"10:30:00+02:00\").time offset", json!("PT2H")),
        ("time(\"23:30:00\") + duration(\"PT45M\")", json!("00:15:00")),
        ("date and time(\"2026-12-24T10:30:00+01:00\") = date and time(\"2026-12-24T09:30:00Z\")", json!(true)),
        ("date and time(date(due), time(\"08:00:00\"))", json!("2026-12-24T08:00:00")),
        ("duration(\"PT36H\")", json!("P1DT12H")),
        ("duration(\"P1D\") / duration(\"PT12H\")", json!(2)),
        ("duration(\"P18M\").years", json!(1)),
        ("years and months duration(date(\"2011-12-22\"), date(\"2013-08-24\"))", json!("P1Y8M")),
        ("@\"2026-12-24\" + @\"P1D\"", json!("2026-12-25")),
        ("day of week(date(due))", json!("Thursday")),
        ("week of year(date(due))", json!(52)),
        ("now() > date and time(\"2020-01-01T00:00:00Z\")", json!(true)),
        ("string(date(due)) + \"!\"", json!("2026-12-24!")),
        ("[1..5]", json!("[1..5]")),
        ("function(a, b) a", json!("function(a, b)")),
    ] {
        assert_eq!(value(text), expected, "{text}");
    }
}

#[test]
fn unary_tests_of_a_cell() {
    let v = vars();
    for (text, input, expected) in [
        ("-", json!(5), true),
        ("", json!(5), true),
        ("5", json!(5), true),
        ("< 10", json!(5), true),
        ("> 5", json!(5), false),
        ("[1..10]", json!(5), true),
        ("]1..5[", json!(5), false),
        ("1, 5, 9", json!(5), true),
        ("< 3, > 4", json!(5), true),
        ("not(1, 2)", json!(5), true),
        ("not(< 10)", json!(5), false),
        ("not(null)", json!(5), true),
        ("\"a\", \"b\"", json!("b"), true),
        ("? > 3", json!(5), true),
        ("string length(?) > 2", json!("Ada"), true),
        ("< x", json!(5), true),
        ("[y..x]", json!(5), true),
        ("list", json!(3), true),
        ("null", json!(null), true),
        ("< 10", json!(null), false),
        ("> 5", json!("a"), false),
        ("> date(\"2026-01-01\")", json!("2026-12-24"), false),
    ] {
        assert_eq!(unary_tests(text, &input, &v), Ok(expected), "{text} for {input}");
    }
    assert!(unary_tests("< ", &json!(1), &v).is_err());
}

#[test]
fn a_condition_has_to_say_yes_or_no() {
    let v = vars();
    assert_eq!(test("x > 5", &v), Ok(true));
    assert_eq!(test("= x > 5", &v), Ok(true), "a leading '=' as BPMN tools write it");
    assert_eq!(test("chekc > 5", &v).unwrap_err(), "the condition gives no answer, because 'chekc' is not set");
    assert!(test("name > 5", &v).unwrap_err().contains("gives no answer (null)"));
    assert!(test("x + 1", &v).unwrap_err().contains("must be true or false, but this gives 8"));
}

#[test]
fn says_what_cannot_be_read() {
    for (text, part) in [
        ("", "empty"),
        ("1 +", "ends too early"),
        ("(1 + 2", "')' is missing"),
        ("[1, 2", "']' is missing"),
        ("'a'", "double quotes"),
        ("a && b", "'and' and 'or' in words"),
        ("1 2", "without an operator"),
        ("if x then 1", "'else' is missing"),
        ("for x in", "ends too early"),
        ("\"open", "closing quote"),
        ("@\"tomorrow\"", "not a date"),
    ] {
        let problem = check(text).unwrap_err();
        assert!(problem.contains(part), "{text:?}: {problem}");
    }
    assert!(check("Applicant Age >= 18 and another unknown name = 1").is_ok(), "names with spaces are accepted unseen");
    assert!(check_unary_tests("not(< 5, [10..20])").is_ok());
    assert!(check_unary_tests("> ").is_err());
}

#[test]
fn numbers_are_decimals_of_34_digits() {
    for (text, expected) in [
        ("0.1 + 0.2 = 0.3", json!(true)),
        ("0.1 + 0.2", json!(0.3)),
        ("1.1 * 3", json!(3.3)),
        ("100 - 99.99", json!(0.01)),
        // Every digit is kept, up to 34; text shows them, JSON holds what a float can.
        ("string(1 / 3)", json!("0.3333333333333333333333333333333333")),
        ("string(2 ** 100)", json!("1267650600228229401496703205376")),
        ("string(12345678901234567890123456789012345678)", json!("12345678901234567890123456789012350000")),
        ("string(0.1 + 0.2)", json!("0.3")),
        ("string(1.10)", json!("1.1")),
        ("9007199254740993 + 1", json!(9007199254740994i64)),
        ("2 ** 0.5 * 2 ** 0.5 = 2", json!(true)),
        ("string(sqrt(2))", json!("1.414213562373095048801688724209698")),
        ("string(exp(1))", json!("2.718281828459045235360287471352662")),
        ("decimal(2.5, 0)", json!(2)),
        ("decimal(0.125, 2)", json!(0.12)),
        ("round half up(0.125, 2)", json!(0.13)),
        // Too large for a number is no number.
        ("10 ** 7000", Json::Null),
        ("1 / 0", Json::Null),
        // What is neither even nor odd is not even and not odd.
        ("[even(2.5), odd(2.5), even(-4), odd(-3)]", json!([false, false, true, true])),
    ] {
        assert_eq!(value(text), expected, "{text}");
    }
    // A number from JSON is the decimal it is written as.
    let vars: Vars = json!({ "price": 0.1, "count": 3 }).as_object().cloned().unwrap();
    assert_eq!(evaluate("price * count = 0.3", &vars).unwrap(), json!(true));
}

#[test]
fn zone_names_follow_the_rules_of_their_zone() {
    for (text, expected) in [
        // Paris is an hour ahead of UTC in winter and two in summer.
        ("date and time(\"2026-01-15T12:00:00@Europe/Paris\") = date and time(\"2026-01-15T11:00:00Z\")", json!(true)),
        ("date and time(\"2026-07-15T12:00:00@Europe/Paris\") = date and time(\"2026-07-15T12:00:00+02:00\")", json!(true)),
        (
            "date and time(\"2026-07-15T12:00:00@Europe/Paris\") < date and time(\"2026-07-15T12:00:00@America/New_York\")",
            json!(true),
        ),
        (
            "string(date and time(\"2026-07-15T12:00:00@America/New_York\") - date and time(\"2026-07-15T12:00:00@Europe/Paris\"))",
            json!("PT6H"),
        ),
        // A day that has 23 hours: the clocks go forward in the night of 29 March 2026.
        (
            "string(date and time(\"2026-03-29T12:00:00@Europe/Paris\") - date and time(\"2026-03-28T12:00:00@Europe/Paris\"))",
            json!("PT23H"),
        ),
        ("string(date and time(\"2026-07-15T12:00:00@Europe/Paris\").time offset)", json!("PT2H")),
        ("date and time(\"2026-07-15T12:00:00@Europe/Paris\").timezone", json!("Europe/Paris")),
        ("string(date and time(\"2026-07-15T12:00:00@Europe/Paris\"))", json!("2026-07-15T12:00:00@Europe/Paris")),
        // A name that is not a zone is no date.
        ("date and time(\"2026-07-15T12:00:00@Europe/Atlantis\")", Json::Null),
        // Equal to the second; the fraction counts for before and after.
        ("time(\"10:30:00.0001\") = time(\"10:30:00.0002\")", json!(true)),
        ("time(\"10:30:00.0001\") < time(\"10:30:00.0002\")", json!(true)),
    ] {
        assert_eq!(value(text), expected, "{text}");
    }
}

#[test]
fn dates_reach_far_beyond_the_common_calendar() {
    for (text, expected) in [
        ("string(date(\"999999999-12-31\"))", json!("999999999-12-31")),
        ("string(date(\"-999999999-01-01\"))", json!("-999999999-01-01")),
        ("date(\"999999999-12-31\").year", json!(999999999)),
        ("string(date(\"999999998-12-31\") + duration(\"P1D\"))", json!("999999999-01-01")),
        ("string(date(\"275760-09-13\") - date(\"1970-01-01\"))", json!("P100000000D")),
        ("day of week(date(\"100000-02-29\"))", json!("Tuesday")),
        ("date(\"1000000000-01-01\")", Json::Null),
        ("string(date and time(\"-0044-03-15T12:00:00Z\") + duration(\"P1Y\"))", json!("-0043-03-15T12:00:00Z")),
    ] {
        assert_eq!(value(text), expected, "{text}");
    }
}

#[test]
fn java_functions_of_java_lang_are_worked_out_without_java() {
    let java = |class: &str, signature: &str, params: &str, args: &str| {
        value(&format!(
            "(function({params}) external {{ java: {{ class: \"{class}\", method signature: \"{signature}\" }} }})({args})"
        ))
    };
    assert_eq!(java("java.lang.Math", "max(double, double)", "a, b", "123.5, 456"), json!(456));
    assert_eq!(java("java.lang.Math", "cos(double)", "a", "0"), json!(1));
    assert_eq!(java("java.lang.Math", "floorMod(int, int)", "a, b", "-7, 3"), json!(2));
    assert_eq!(java("java.lang.String", "valueOf(double)", "a", "123"), json!("123.0"));
    assert_eq!(
        java("java.lang.String", "format(java.lang.String, [Ljava.lang.Object;)", "f, a, b", "\"%s has %d\", \"Ada\", 3"),
        json!("Ada has 3")
    );
    assert_eq!(java("java.lang.Integer", "valueOf(java.lang.String)", "a", "\"42\""), json!(42));
    // An int does not take a fraction, and what is not in the table is no function.
    assert_eq!(java("java.lang.Math", "abs(int)", "a", "1.5"), Json::Null);
    assert_eq!(java("java.lang.System", "exit(int)", "a", "0"), Json::Null);
    assert_eq!(java("java.lang.Runtime", "exec(java.lang.String)", "a", "\"ls\""), Json::Null);
    assert!(super::java_emulated("java.lang.Math", "max(double, double)"));
    assert!(!super::java_emulated("java.lang.System", "exit(int)"));
    assert_eq!(
        super::external_methods(
            "function(a) external { java: { class: \"java.lang.System\", method signature: \"exit(int)\" } }"
        ),
        [("java.lang.System".to_string(), "exit(int)".to_string())]
    );
}

#[test]
fn patterns_know_unicode_blocks_and_back_references() {
    for (text, expected) in [
        ("matches(\"abc\", \"^\\p{IsBasicLatin}+$\")", json!(true)),
        ("matches(\"αβγ\", \"^\\p{IsBasicLatin}+$\")", json!(false)),
        ("matches(\"αβγ\", \"^\\p{IsGreek}+$\")", json!(true)),
        ("matches(\"abc\", \"^\\P{IsGreek}+$\")", json!(true)),
        // The same thing twice: a reference back to the first group.
        ("matches(\"abcabc\", \"^(abc)\\1$\")", json!(true)),
        ("matches(\"abcabd\", \"^(abc)\\1$\")", json!(false)),
        ("replace(\"aa bb cd\", \"(\\w)\\1\", \"<$1>\")", json!("<a> <b> cd")),
        // With the flag x, white space in the pattern does not count.
        ("matches(\"hello world\", \"hello world\", \"x\")", json!(false)),
        ("matches(\"helloworld\", \"hello world\", \"x\")", json!(true)),
    ] {
        assert_eq!(value(text), expected, "{text}");
    }
}
