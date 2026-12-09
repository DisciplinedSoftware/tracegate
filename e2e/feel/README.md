# Outside checks of Tracegate's FEEL and DMN

Two checks that do not rely on Tracegate's own tests.

## feelin

`cases.mjs` holds 338 expressions and 44 unary tests. `run.mjs` runs each through
[feelin](https://github.com/nikku/feelin) (8.3.1, the version the lock file pins) and through
Tracegate (the `feel_cli` example of the backend) and compares the answers. It is a gate: it
exits with 1 when the two differ on a case that `known.mjs` does not list, and when `known.mjs`
lists a difference that is no longer there.

    npm ci                 # feelin
    (cd ../../backend && cargo build --example feel_cli)
    node run.mjs ../../backend/target/debug/examples/feel_cli
    #   --all    every case with both answers
    #   --known  the listed differences, each with who is right and the proof

`known.mjs` is the list of the differences that are settled: the expression, what feelin and
Tracegate answer, who is right, and the proof - the clause and table of the DMN 1.5
specification (OMG formal/24-01-01) and, where there is one, the case of the DMN TCK that tests
the rule. Today it holds 23 entries, and in each the standard sides with Tracegate (decimal
numbers, `if` with a condition that is not a boolean, positions out of range, `min` and `max`
of texts, `date` of a text with a time, arithmetic on durations, comparing a date with a
number, `instance of list<...>`, the range functions on points and ranges). Where the standard
does not decide, Tracegate follows feelin: `even(2.5)` and `odd(2.5)` are false.

A new difference is settled in one of two ways: Tracegate is changed, or the difference is
added to `known.mjs` with its proof. Numbers are compared with a relative tolerance of 1e-9,
because feelin computes with binary doubles and Tracegate with 34 decimal digits.

## DMN TCK

The kit is a git submodule of this repository (`third_party/dmn-tck`, pinned to one commit), and
`cargo test` runs it with everything else: all 116 cases of level 2 and all 3321 of level 3 pass,
and the test fails when one stops passing, or when the submodule was not fetched.

    git submodule update --init --depth 1 third_party/dmn-tck
    (cd ../../backend && cargo test --test dmn_tck -- --nocapture)
    DMN_TCK_VERBOSE=1 ...   # every failing case with expected and actual value
    DMN_TCK_ONLY=0085 ...   # only the folders with that text in their name
    DMN_TCK_EXACT=1 ...     # numbers digit for digit (30 cases then fail: the kit writes some results rounded)
    DMN_TCK_DIR=/path ...   # another checkout of the kit
    DMN_TCK_SKIP=1 ...      # leave the kit out, on a machine that cannot fetch it
