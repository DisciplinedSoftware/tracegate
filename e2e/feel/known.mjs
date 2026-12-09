// The differences between feelin and Tracegate's FEEL that are known and settled: for each, the
// expression, what each side answers, who is right, and the proof.
//
// `run.mjs` fails on a difference that is not in this list, and on an entry of this list that no
// longer differs or whose answers changed: an entry is removed when the two agree.
//
// The proofs name the DMN 1.5 specification (OMG formal/24-01-01) by clause and table, and the
// cases of the DMN TCK (https://github.com/dmn-tck/tck, TestCases/compliance-level-3) that test
// the same rule; Tracegate passes every one of them (see backend/tests/dmn_tck.rs). `third` is
// what Camunda's FEEL (feel-scala 1.22.1) answers, as one more opinion; it is not run here.
//
// Where the standard does not decide, Tracegate follows feelin, so nothing of that kind is listed.

const RANGES = "DMN 1.5 §10.3.4.7, Table 78 (Semantics of range functions) gives this very example with the result true.";
const DURATIONS = "DMN 1.5 §10.3.2.15, Table 59 (Specific semantics of multiplication and division) defines duration × number, duration / number and duration / duration.";

export const known = [
  {
    text: "0.1 + 0.2 = 0.3", feelin: false, tracegate: true, right: "Tracegate", third: true,
    proof: "DMN 1.5 §10.3.2.3.1: 'FEEL Numbers are based on IEEE 754-2008 Decimal128 format, with 34 decimal digits of precision'. In decimals 0.1 + 0.2 is 0.3; feelin adds binary doubles and gets 0.30000000000000004.",
  },
  {
    text: "if x then 1 else 2", feelin: 1, tracegate: 2, right: "Tracegate", third: 2,
    proof: "x is 7. DMN 1.5 §10.3.2.15, Table 49, grammar rule 45: 'if FEEL(e1) is true then FEEL(e2) else FEEL(e3)'. 7 is not true, so the else branch is taken; feelin takes any value that is not false or null for true.",
  },
  {
    text: "substring(\"foobar\", 0)", feelin: "r", tracegate: null, right: "Tracegate", third: "",
    proof: "DMN 1.5 §10.3.4.3, Table 74, note 1: 'start position must be a non-zero integer (0 scale number) in the range [-L..L]'; §10.3.2.16: a built-in function given input outside its defined domain 'SHALL return null'. (Three engines, three answers: only null is the standard's.)",
  },
  {
    text: "insert before(list, 5, 0)", feelin: [3, 1, 2, 0], tracegate: null, right: "Tracegate", third: [3, 1, 2, 0],
    proof: "list has 3 elements. DMN 1.5 §10.3.4.4, Table 75, note 1: 'position must be a non-zero integer (0 scale number) in the range [-L..L], where L is the length of the list'; §10.3.2.16: outside the domain the function 'SHALL return null'. feelin and feel-scala append instead.",
  },
  {
    text: "min(words)", feelin: null, tracegate: "a", right: "Tracegate", third: "a",
    proof: "DMN 1.5 §10.3.4.4, Table 75: min and max take a 'non-empty list of comparable items'; strings are comparable (§10.3.2.15, Table 54, string). feelin only takes numbers.",
  },
  {
    text: "max(\"a\", \"b\")", feelin: null, tracegate: "b", right: "Tracegate", third: "b",
    proof: "DMN 1.5 §10.3.4.4, Table 75: max takes an 'argument list of one or more comparable items'; strings are comparable (§10.3.2.15, Table 54, string).",
  },
  {
    text: "date(dt)", feelin: "2026-12-24", tracegate: null, right: "Tracegate", third: null,
    proof: "dt is the text \"2026-12-24T10:30:00+01:00\". DMN 1.5 §10.3.4.1, Table 72: date(from) takes a 'date string – a string value in the lexical space of the date datatype specified by XML Schema Part 2', which a date with a time is not; §10.3.2.16 then gives null. TCK 1115-feel-date-function, cases 031 (date(\"2012-12-25T\")) and 040 (date(\"2012T-12-2511:00:00Z\")) expect null. date(date and time(dt)) is the way, and both engines agree on it.",
  },
  {
    text: "duration(\"P1D\") * 2", feelin: null, tracegate: "P2D", right: "Tracegate", third: "PT48H",
    proof: DURATIONS + " TCK 0100-arithmetic, case multiply_lhs_dtDuration_by_rhs_number_001 (@\"P1D\" * 10 = P10D).",
  },
  {
    text: "duration(\"P1D\") / 2", feelin: null, tracegate: "PT12H", right: "Tracegate", third: "PT12H",
    proof: DURATIONS + " TCK 0100-arithmetic, case divide_lhs_dtDuration_by_rhs_number_001 (@\"P10D\" / 10 = P1D).",
  },
  {
    text: "duration(\"P2D\") / duration(\"P1D\")", feelin: null, tracegate: 2, right: "Tracegate", third: 2,
    proof: DURATIONS + " TCK 0100-arithmetic, case divide_lhs_dtDuration_by_rhs_dtDuration_001 (@\"P10D\" / @\"P5D\" = 2).",
  },
  {
    text: "duration(\"P1Y\") * 2", feelin: null, tracegate: "P2Y", right: "Tracegate", third: "P2Y",
    proof: DURATIONS + " TCK 0100-arithmetic, case multiply_lhs_ymDuration_by_rhs_number_001 (@\"P1Y\" * 10 = P10Y).",
  },
  {
    text: "years and months duration(date(\"2011-12-22\"), date(\"2013-08-24\"))", feelin: "P1Y8M2D", tracegate: "P1Y8M", right: "Tracegate", third: "P1Y8M",
    proof: "DMN 1.5 §10.3.4.1, Table 72 gives this very example: '= duration(\"P1Y8M\")'. TCK 1121-feel-years-and-months-duration-function, case 008 expects P1Y8M. A years and months duration has no days.",
  },
  {
    text: "date(\"2026-12-24\") < 5", feelin: false, tracegate: null, right: "Tracegate", third: null,
    proof: "DMN 1.5 §10.3.2.15, Table 52: for e1 < e2, 'e1 and e2 must both be of the same kind/datatype – both numbers, both strings, etc.'; a date and a number are not, and what is outside the domain is null (§10.3.2.16).",
  },
  {
    text: "list instance of list<number>", feelin: { error: true }, tracegate: true, right: "Tracegate", third: "cannot be read",
    proof: "list is [3, 1, 2]. DMN 1.5 §10.3.1.2, grammar rule 52: type = ... | \"list\" \"<\" type \">\" | ...; §10.3.2.15, Table 61: '[123] instance of list<number> is true'. TCK 0070-feel-instance-of, cases list_008 ([1,2,3] instance of list<Any>) and list_018 to list_021. feelin and feel-scala cannot read a list type.",
  },
  {
    text: "list instance of list<string>", feelin: { error: true }, tracegate: false, right: "Tracegate", third: "cannot be read",
    proof: "As above: grammar rule 52 and Table 61 of DMN 1.5; a list of numbers does not conform to list<string> (§10.3.2.9.2).",
  },
  { text: "during(5, [1..10])", feelin: null, tracegate: true, right: "Tracegate", third: true, proof: RANGES },
  { text: "starts(1, [1..10])", feelin: null, tracegate: true, right: "Tracegate", third: true, proof: RANGES },
  { text: "started by([1..10], 1)", feelin: null, tracegate: true, right: "Tracegate", third: true, proof: RANGES },
  { text: "finishes(10, [1..10])", feelin: null, tracegate: true, right: "Tracegate", third: true, proof: RANGES },
  { text: "finished by([1..10], 10)", feelin: null, tracegate: true, right: "Tracegate", third: true, proof: RANGES },
  { text: "coincides([1..5], [1..5])", feelin: null, tracegate: true, right: "Tracegate", third: true, proof: RANGES },
  { text: "overlaps before([1..5], [3..8])", feelin: null, tracegate: true, right: "Tracegate", third: true, proof: RANGES },
  { text: "overlaps after([3..8], [1..5])", feelin: null, tracegate: true, right: "Tracegate", third: true, proof: RANGES },
];
