// The table of expressions and unary tests compared between feelin and Tracegate's FEEL.
export const vars = {
  x: 7, y: 2.5, name: "Ada", flag: true, off: false, nothing: null,
  list: [3, 1, 2], words: ["b", "a", "c"], nested: [[1, 2], [3]],
  "Applicant Age": 20, "Monthly Income": 4200.5,
  order: { id: "o-1", lines: [{ sku: "a", price: 10, qty: 2 }, { sku: "b", price: 2.5, qty: 4 }], customer: { name: "Bo", "home town": "Oslo" } },
  d: "2026-12-24", t: "10:30:00", dt: "2026-12-24T10:30:00+01:00",
};

export const expressions = [
  // arithmetic
  "1 + 2 * 3", "(1 + 2) * 3", "10 / 4", "2 ** 10", "2 ** -1", "-2 ** 2", "2 ** 3 ** 2", "7 - 10", "1 / 0", "0.1 + 0.2",
  "0.1 + 0.2 = 0.3", "x * y", "x - y - 1", "-x", "- -x", "1.5e3", ".5 + .5", "10 / 3 * 3", "x + nothing", "\"a\" + \"b\"",
  "\"a\" + 1", "1 + \"a\"", "x / 2 + y * 2", "2 * (x + 1) / 4", "100 - 99.99",
  // comparison
  "x > 5", "x >= 7", "x < 7", "x <= 7", "x = 7", "x != 7", "x = \"7\"", "name = \"Ada\"", "name != \"Ada\"", "name < \"Bob\"",
  "nothing = null", "x = null", "x != null", "missing = null", "flag = true", "[1, 2] = [1, 2]", "[1, 2] = [2, 1]",
  "{a: 1} = {a: 1}", "{a: 1, b: 2} = {b: 2, a: 1}", "x between 1 and 10", "x between 8 and 10", "name between \"A\" and \"B\"",
  "x in [1..10]", "x in (1..7)", "x in [7..7]", "x in (1, 7, 9)", "x in (< 5, > 6)", "x in [1, 2, 3]", "name in (\"Ada\", \"Bo\")",
  "x in < 10", "x in >= 8", "5 in ]1..5[", "5 in [1..5[", "1 in ]1..5]", "x in (list)",
  // logic
  "true and true", "true and false", "true and null", "false and null", "null and null", "true or null", "false or null",
  "false or false", "not(true)", "not(null)", "not(x > 5)", "flag and not(off)", "x > 5 and y < 3", "x > 5 or y > 3",
  "flag and x", "1 and true",
  // if / for / quantified
  "if x > 5 then \"big\" else \"small\"", "if nothing then 1 else 2", "if x then 1 else 2",
  "if x > 5 then if y > 5 then 1 else 2 else 3",
  "for i in 1..3 return i * i", "for i in 3..1 return i", "for a in list return a + 1", "for a in [1, 2], b in [10, 20] return a + b",
  "for i in 1..4 return if i = 1 then 1 else i * partial[-1]", "for l in order.lines return l.price * l.qty",
  "some a in list satisfies a > 2", "some a in list satisfies a > 3", "every a in list satisfies a > 0", "every a in list satisfies a > 1",
  "some a in [] satisfies a > 0", "every a in [] satisfies a > 0", "some a in [1, 2], b in [2, 3] satisfies a = b",
  // lists, filters, paths
  "list[1]", "list[-1]", "list[0]", "list[4]", "list[item > 1]", "list[item = 9]", "nested[1][2]", "order.lines[1].sku",
  "order.lines.price", "order.lines[price > 5].sku", "order.lines[qty > 1 and price < 5]", "order.customer.name",
  "order.customer.home town", "order.missing", "order.missing.deeper", "[1, 2, 3][item >= 2][1]", "{a: 1, b: a + 1}.b",
  "{\"a b\": 1}.a b", "{a: {b: [1, 2]}}.a.b[2]", "[{a: 1}, {a: 2}].a", "[{a: 1}, {b: 2}].a", "x[1]", "[]", "[[]]",
  "count(order.lines[price * qty >= 10])", "Applicant Age >= 18", "Monthly Income * 12",
  // strings
  "string length(\"héllo\")", "upper case(name)", "lower case(\"ABC\")", "substring(\"foobar\", 3)", "substring(\"foobar\", 3, 2)",
  "substring(\"foobar\", -2)", "substring(\"foobar\", 0)", "substring before(\"foobar\", \"bar\")", "substring after(\"foobar\", \"foo\")",
  "substring before(\"foobar\", \"x\")", "contains(\"foobar\", \"ob\")", "starts with(name, \"A\")", "ends with(name, \"a\")",
  "matches(\"foobar\", \"^fo*b\")", "matches(\"FooBar\", \"foo\", \"i\")", "replace(\"abcd\", \"(ab)|(a)\", \"[1=$1][2=$2]\")",
  "replace(\"abc\", \"b\", \"\")", "split(\"a;b;;c\", \";\")", "split(\"a b  c\", \"\\\\s+\")", "string join([\"a\", \"b\"], \", \")",
  "string join(words)", "string(1.5)", "string(true)", "string(null)", "string([1, \"a\"])", "string(x) + \"!\"",
  // numbers
  "decimal(1/3, 2)", "decimal(2.5, 0)", "decimal(3.5, 0)", "floor(1.5)", "floor(-1.5)", "ceiling(1.5)", "ceiling(-1.5)",
  "round up(5.5, 0)", "round up(-5.5, 0)", "round down(5.5, 0)", "round down(-5.5, 0)", "round half up(5.5, 0)",
  "round half up(-5.5, 0)", "round half down(5.5, 0)", "round half down(-5.5, 0)", "round up(1.121, 2)", "round down(1.126, 2)",
  "abs(-3)", "modulo(12, 5)", "modulo(-12, 5)", "modulo(12, -5)", "modulo(10.1, 4.5)", "sqrt(16)", "sqrt(-1)", "log(1)",
  "exp(0)", "odd(5)", "even(5)", "even(2.5)", "odd(2.5)", "odd(-3)", "number(\"1,000.5\", \",\", \".\")", "number(\"1 000,5\", \" \", \",\")",
  "number(\"abc\", \",\", \".\")",
  // list functions
  "list contains(list, 2)", "list contains(list, 9)", "count(list)", "min(list)", "max(list)", "min(1, 2, 3)", "max([])",
  "sum(list)", "sum([])", "sum(1, 2, 3)", "mean(list)", "mean([])", "all([true, true])", "all([true, false])", "all([])",
  "all([true, null])", "any([false, true])", "any([])", "any([false, null])", "sublist(list, 2)", "sublist(list, 1, 2)",
  "sublist(list, -1)", "append(list, 4, 5)", "concatenate(list, [9], [8, 7])", "insert before(list, 1, 0)",
  "insert before(list, 5, 0)", "remove(list, 2)", "reverse(list)", "index of([1, 2, 1], 1)", "union([1, 2], [2, 3])",
  "distinct values([1, 2, 1, 3, 2])", "flatten([[1, [2]], 3])", "product([2, 3, 4])", "median([3, 1, 2])", "median([4, 1, 2, 3])",
  "median([])", "stddev([2, 4, 7, 5])", "stddev([1])", "mode([6, 3, 9, 6, 6])", "mode([6, 1, 9, 6, 1])", "mode([])",
  "sort(list, function(a, b) a < b)", "sort(words, function(a, b) a > b)", "min(words)", "max(\"a\", \"b\")",
  // functions
  "(function(a, b) a + b)(1, 2)", "{f: function(n) n * 2, r: f(4)}.r", "{add: function(a, b) a + b, r: add(b: 1, a: 2)}.r",
  "substring(string: \"foobar\", start position: 3)", "{f: function(n) if n <= 1 then 1 else n * f(n - 1), r: f(5)}.r",
  "date(year: 2020, month: 2, day: 29)", "unknown function(1)", "x(1)",
  // dates and times
  "date(\"2026-12-24\")", "date(2026, 12, 24)", "date(\"2026-02-30\")", "date(d)", "date(dt)", "date(d).year", "date(d).month",
  "date(d).day", "date(d).weekday", "time(\"10:30:00\")", "time(t).hour", "time(\"10:30:00+02:00\").time offset",
  "time(10, 30, 0)", "date and time(\"2026-12-24T10:30:00\")", "date and time(dt)", "date and time(dt).hour",
  "date and time(date(d), time(t))", "date and time(d)", "duration(\"P1DT2H\")", "duration(\"P1Y6M\")", "duration(\"PT90M\")",
  "duration(\"P1DT2H\").hours", "duration(\"P1Y6M\").months", "duration(\"P1Y6M\").years", "duration(\"PT36H\").days",
  "date(\"2026-12-24\") - date(\"2026-12-01\")", "date(\"2026-12-24\") + duration(\"P7D\")",
  "date(\"2026-12-24\") - duration(\"P7D\")", "date(\"2020-02-29\") + duration(\"P1Y\")", "date(\"2026-01-31\") + duration(\"P1M\")",
  "date and time(\"2026-12-24T10:30:00\") + duration(\"PT36H\")", "date and time(\"2026-12-24T10:30:00Z\") - date and time(\"2026-12-24T09:00:00Z\")",
  "time(\"10:30:00\") + duration(\"PT45M\")", "time(\"23:30:00\") + duration(\"PT45M\")", "duration(\"P1D\") + duration(\"PT12H\")",
  "duration(\"P1D\") * 2", "duration(\"P1D\") / 2", "duration(\"P2D\") / duration(\"P1D\")", "duration(\"P1Y\") * 2",
  "date(\"2026-12-24\") > date(\"2026-12-01\")", "date(\"2026-12-24\") = date(\"2026-12-24\")", "date(d) in [date(\"2026-12-01\")..date(\"2026-12-31\")]",
  "time(\"10:30:00\") < time(\"11:00:00\")", "duration(\"P1D\") > duration(\"PT23H\")", "duration(\"P1Y\") = duration(\"P12M\")",
  "date and time(\"2026-12-24T10:30:00+01:00\") = date and time(\"2026-12-24T09:30:00Z\")",
  "years and months duration(date(\"2011-12-22\"), date(\"2013-08-24\"))", "day of week(date(\"2026-12-02\"))",
  "day of year(date(\"2026-12-02\"))", "week of year(date(\"2026-12-02\"))", "month of year(date(\"2026-12-02\"))",
  "@\"2026-12-24\"", "@\"P1D\" + @\"PT1H\"", "@\"2026-12-24T10:00:00\".hour", "date(\"2026-12-24\") < 5", "abs(duration(\"-P1D\"))",
  "string(date(\"2026-12-24\"))", "string(duration(\"PT90M\"))", "is(date(\"2026-12-24\"), date(\"2026-12-24\"))",
  // contexts
  "{}", "{a: 1, b: \"x\"}", "get value({a: 1}, \"a\")", "get value({a: 1}, \"b\")", "get entries({a: 1, b: 2})",
  "context put({a: 1}, \"b\", 2)", "context put({a: 1}, \"a\", 2)", "context merge([{a: 1}, {b: 2}, {a: 3}])",
  "context([{key: \"a\", value: 1}])", "{a: 1}.a + {b: 2}.b",
  // instance of
  "x instance of number", "name instance of string", "flag instance of boolean", "list instance of list<number>",
  "list instance of list<string>", "nothing instance of number", "date(d) instance of date", "order instance of context<id: string>",
  "x instance of Any", "duration(\"P1D\") instance of days and time duration", "duration(\"P1Y\") instance of years and months duration",
  // ranges
  "before(1, 10)", "before([1..5], 10)", "before(10, [1..5])", "after([5..10], [1..5))", "meets([1..5], [5..10])",
  "meets([1..5), [5..10])", "overlaps([1..5], [3..8])", "includes([1..10], 5)", "includes([1..10], [4..6])", "during(5, [1..10])",
  "starts(1, [1..10])", "started by([1..10], 1)", "finishes(10, [1..10])", "finished by([1..10], 10)", "coincides([1..5], [1..5])",
  "overlaps before([1..5], [3..8])", "overlaps after([3..8], [1..5])", "met by([5..10], [1..5])",
  // comments and odds
  "1 + /* one */ 1", "1 + 1 // two", "\"tab\\there\"", "\"quote \\\" inside\"", "null", "true", "[1, null]",
];

// [test, input]
export const unary = [
  ["-", 5], ["5", 5], ["5", 6], ["< 10", 5], ["<= 5", 5], ["> 5", 5], [">= 5", 5], ["[1..10]", 5], ["(1..5)", 5], ["]1..5]", 5],
  ["[5..5]", 5], ["1, 5, 9", 5], ["1, 2", 5], ["< 3, > 4", 5], ["not(5)", 5], ["not(1, 2)", 5], ["not(< 10)", 5],
  ["\"a\"", "a"], ["\"a\", \"b\"", "b"], ["\"a\"", "b"], ["not(\"a\")", "b"], ["true", true], ["false", true],
  ["? > 3", 5], ["? * 2 = 10", 5], ["? in [1..3]", 5], ["x", 7], ["< x", 5], ["[y..x]", 5], ["list", 3],
  ["date(\"2026-12-24\")", null], ["null", null], ["-", null], ["< 10", null], ["> 5", "a"], ["starts with(?, \"A\")", "Ada"],
  ["string length(?) > 2", "Ada"], ["[1..5], [8..10]", 9], ["not([1..5], [8..10])", 9], ["x - 2", 5], ["> x - 3", 5],
  ["<= y * 2", 5], ["\"Ada\", name", "Ada"], ["not(null)", 5],
];
