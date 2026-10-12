// The merge below makes `x` itself bottom in cue-rs; the comprehension reads it.
z: [for k, _ in x {k}]
x: {a: b: 1, c: 1}
x: a: b: 2
