# Arizona

An executable programming language designed to be read and written by AI models:
little syntax, few tokens, one way to do each thing.

Status: v0.1, a tree-walking interpreter written in Rust with no dependencies.

## Usage

```sh
cargo run -- examples/demo.az   # run a file
cargo run -- -e 'print(1 + 2)'  # run a snippet
cargo run                       # REPL
cargo test                      # tests
```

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

Builtins: `print len str num type push pop keys vals has map filter reduce sum
join split sort rev range slice abs floor sqrt min max upper lower trim assert`.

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
  (this is how closures work). That can clobber globals by accident; an explicit
  declaration syntax may be worth its cost.
- Optional types and contracts (give the AI the signature without reading the body).
- Modules/imports, error handling (`try`/results), file I/O.
- Insertion-ordered maps (today they are sorted by key).
