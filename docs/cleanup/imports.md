# Import reports and their exceptions

Two non-failing xtask reports back the I2 import sweep:

```
cargo xtask structure --report qualified-types
cargo xtask structure --report imported-functions
```

`qualified-types` lists type paths with three or more segments used at least
twice in one file. `imported-functions` lists `use a::b::name` imports whose
leaf is called as a function in that file (a macro `name!`, a module `name::`
or a value import is not listed).

## qualified-types

After the I2 sweep the report lists 154 entries. They are kept: each names a
type by its full path inside one function or field list, and importing it at
the top of the file would either shadow a same-named type already imported
there (for example `Operation`, `DebugCommand`, `Receiver`) or add an import
that one function uses. The GSG exception that applies is
`use-the-appropriate-import-mechanism`: a local, fully qualified path is
preferred when the name is used once in a scope and an import would obscure
which type is meant.

## imported-functions

After the I2 sweep the report lists 411 entries. They are kept under GSG
`qualify-calls-to-top-level-functions-with-a-module-name`'s exception for
small single-purpose modules: the module exists to export those functions and
its name already says what they do. The groups are:

| Module | Entries | Why it stays |
|---|---|---|
| `gpui` | 82 | framework constructors (`div`, `px`, `size`); qualifying them adds noise to every element tree |
| `super` / `super::super` | 85 | leaf modules of the same crate whose whole surface is the re-exported items |
| `crate::lotus_window` and its leaves | 47 | the window's own vocabulary, re-exported once by the module root |
| `lotus_session::supervisor` | 15 | the public supervisor facade |
| `super::operation`, `super::update`, `super::debug` | 23 | one-purpose controller leaves |
| `crate::poison` | 5 | the single lock helper |
| other leaves | remainder | each is a one-purpose module; the report line names it |

A new import of a free function from a module that holds several unrelated
items should be qualified instead; the report is how that is reviewed.
