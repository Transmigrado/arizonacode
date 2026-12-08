# Arizona

An executable programming language designed to be read and written by AI models:
little syntax, few tokens, one way to do each thing.

Status: v0.1, a tree-walking interpreter written in Rust. It runs scripts, builds
standalone executables, and builds desktop apps with a graphical interface (macOS only
for now).

## Usage

```sh
cargo run -- examples/demo.az   # run a file
cargo run -- -e 'print(1 + 2)'  # run a snippet
cargo run                       # REPL
cargo test                      # tests

cargo install --path .          # install the `arizona` command
arizona script.az arg1 arg2     # run a script with arguments
arizona build app.az -o app     # make a standalone executable
arizona build app.az --app      # make a macOS app with a window (app.app)
```

`arizona build` writes one file containing the interpreter, the script and every module it
reaches through `use`. It runs on machines of the same OS and CPU type without Arizona
installed: `./app arg1 arg2`.

A script can also be run directly if its first line is `#!/usr/bin/env arizona` and it is
marked executable (`chmod +x script.az`); that form needs the `arizona` command.

## The language at a glance

```
# comment
x = 10                          # assignment declares; no let/var/const
name = "Ana"
print("hi {name}, x={x * 2}")   # interpolation with {expr}; \{ for a literal brace

fn double(n) = n * 2            # single-expression function
fn sign(n) {                    # block function: the last value is the result
  if n < 0 { ret -1 }
  if n == 0 { ret 0 }
  1
}

size = if x > 5 { "big" } else { "small" }   # if is an expression

nums = [1, 2, 3]
user = {name: "Ana", age: 31}
user.age += 1
nums[-1]                        # negative indexes count from the end

for n in nums { print(n) }
for i in 0..3 { print(i) }      # range, end excluded
while x > 0 { x -= 1 }          # also: break, next

# lambdas and pipes: a |> f(b) is f(a, b)
1..11
  |> filter(n -> n % 2 == 0)
  |> map(n -> n * n)
  |> sum
  |> print
```

Types: `nil`, `bool`, `num` (f64), `str`, `list`, `map`, `fn`.
Operators: `+ - * / %`, `== != < <= > >=`, `and or not`, `..`, `|>`.

## Errors

```
fn half(n) {
  if n % 2 == 1 { fail("odd: {n}") }   # raise an error
  n / 2
}

x = try { half(7) } catch e { 0 }      # e is the message; try is an expression
y = try { read("missing.txt") }        # without catch, an error gives nil
```

An uncaught error stops the program with `file:line: message` and exit code 1.

## Modules

```
use shapes                 # loads shapes.az next to the current file
use "lib/textutil"         # loads lib/textutil.az, bound as textutil

print(shapes.area(2))
```

A module is a map of the names its file defines at the top level. Each file has its own
scope and is loaded once.

## Graphical interface (UI)

```
count = 0

fn view() = [
  heading("Counter"),
  label("Clicked {count} times"),
  row(
    button("+1", () -> count += 1),
    button("Reset", () -> count = 0),
  ),
]

window("Counter", 420, 260, view)
```

`window(title, view)` or `window(title, width, height, view)` opens a window and returns
when it is closed. `view` is a function that returns the widgets to show; it is called again
for every frame, so the window always reflects the current state. Callbacks change the state.

| Widget | Meaning |
| --- | --- |
| `label(text)` `heading(text)` | Text |
| `button(text, on_click)` | `on_click()` runs when pressed |
| `field(value, on_change)` | Text input; `on_change(new_text)`. Optional third argument: `on_enter()` |
| `check(text, value, on_change)` | Checkbox; `on_change(bool)` |
| `slider(value, min, max, on_change)` | `on_change(number)` |
| `row(a, b, ...)` `col(a, b, ...)` | Horizontal / vertical layout; also accept one list |
| `sep()` | Separator line |

Widgets are plain maps, so a view can build them with `map`, `filter` and `if`. In a view,
`nil` draws nothing and a nested list is flattened.

`arizona build app.az --app -o dist/App` produces `dist/App.app`, which opens from Finder
without a terminal. The UI is drawn with [egui](https://github.com/emilk/egui); build the
interpreter with `cargo build --no-default-features` for a terminal-only version with no
dependencies.

## Builtins

| Area | Functions |
| --- | --- |
| Output / input | `print eprint input` |
| Program | `args env exit fail assert sh now sleep rand` |
| Files | `read write append exists isdir ls rm mkdir` |
| JSON | `to_json from_json` |
| Text | `str num len upper lower trim split join replace find starts ends lines slice has` |
| Lists | `push pop del map filter reduce sum sort rev range slice find has len` |
| Maps | `keys vals has del len` |
| Math | `abs floor ceil round sqrt pow min max` |
| UI | `window label heading button field check slider row col sep` |
| Other | `type` |

Notes: `sh(cmd)` runs a shell command and returns `{code, out, err}`. `sort(list, fn)` sorts
by a key. `to_json(v, 2)` pretty-prints. `rm` removes a file or an empty directory only.

## Examples

- `examples/demo.az` - tour of the syntax.
- `examples/calc.az` - interactive calculator: tokenizer, recursive-descent parser, input loop.
- `examples/todo/todo.az` - command-line todo list with JSON storage, split into two modules.
- `examples/ui/counter.az` - a window with buttons and a text field.
- `examples/ui/todo.az` - todo list app with a window, saved as JSON.

## Design decisions (and why)

| Decision | Reason |
| --- | --- |
| No `;`, no `let`, no mandatory `return` | Each is a token that carries no meaning. |
| Braces instead of indentation | A model cannot break the program with a stray space; blocks are unambiguous. |
| Short, common keywords (`fn`, `if`, `ret`) | They are usually a single token in BPE tokenizers; rare or Unicode symbols usually cost more. |
| Everything is an expression (`if`, blocks) | Avoids temporary variables and duplicated branches. |
| Pipes (`\|>`) | Data flow reads in order, without nested parentheses. |
| Interpolation `"{x}"` | Shorter than concatenation or `format` calls. |
| Only functions create scope | Fewer rules to remember; `if`/`for` share their function's scope. |

## Open questions / to do

- **Measure, don't assume.** There is no benchmark yet that counts real tokens for
  equivalent programs in Arizona, Python and JS. Until there is, the saving is a hypothesis.
- **Assignment scope.** Today `x = 1` inside a function updates an outer `x` if one exists
  (this is how closures work, and how UI callbacks change state). That can clobber a
  file's top-level names by accident; an explicit declaration syntax may be worth its cost.
  Builtins are never overwritten: `sum = 0` shadows `sum` in the current file.
- Optional types and contracts (give the AI the signature without reading the body).
- No HTTP client yet (`sh("curl ...")` works as a stopgap).
- Errors are plain message strings; there are no error types or stack traces.
- UI is basic: one window, a fixed set of widgets, no images, styling or menus. Apps are
  built for the OS and CPU of the machine that builds them, and are not code-signed.
- Insertion-ordered maps (today they are sorted by key).
