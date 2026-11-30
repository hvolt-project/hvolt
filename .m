aim: construct the whole class, not just its members

The component printer now builds every member of a class: the constructor, the
lifecycle members, the field declarations, `initialRender` with its frames,
`rerender`, and `getEntryName` for an entry. All of it is node construction —
no part of the class is spelled as text.

What the emitter does that the construction reproduces, each read from its own
output rather than inferred:

- V1's constructor takes `paramsLambda = undefined`, calls `super` with four
  arguments, installs `paramsGenerator_` behind a `typeof` test and then calls
  `setInitiallyProvidedValue`; V2 takes three arguments and does none of that.
- V1's lifecycle members are typed with `<Name>_Params`, `purgeVariableDependenciesOnElmtId`
  takes an untyped `rmElmtId`, and `aboutToBeDeleted` always carries the same two
  statements; V2 emits `public resetStateVarsOnReuse(params: Object): void`.
- A frame is one `observeComponentCreation2` call; its children come after it at
  the same depth and the pops come back in reverse.

Two defects found while getting there, both measured:

- `all_construction_arguments` dropped a call's last argument unconditionally, on
  the assumption it was the appended child block. `Text('x')` has no block, so
  its only parameter was erased and every child frame printed `create()`.
- The coverage test stopped the emitter's block at `end + 2`, one byte short of
  the closing newline, so every comparison failed on length while the text was
  identical. 0/653 was a measurement bug, not a printing one.

`aim::node`'s types derive `Clone`: printing a frame restates its constructor
arguments, and cloning one node is cheaper than a second spelling of it.

Coverage: 334/653 fixture components now print byte-identically to the emitter,
up from 0. cargo test --lib: 1037 passed, 0 failed.
