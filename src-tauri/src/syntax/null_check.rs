//! Rider's "Check for null" at the caret: the expression there, and the edits
//! that check it. Syntax only: whether its type can be null is for the caller
//! (lib/csharpNullCheck.ts), which can ask the language server.

use serde::Serialize;
use tree_sitter::Node;

use super::{Outliner, Position, Range};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NullCheckFix {
    pub title: String,
    pub range: Range,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NullCheck {
    /// As written: "subText", "this.target".
    pub expression: String,
    /// The type it is declared with in this file, when that shows ("TMPro.TMP_Text").
    pub type_name: Option<String>,
    pub fixes: Vec<NullCheckFix>,
}

/// Bodies whose code does not run where it is written, or that hold no statements.
const BARRIERS: &[&str] = &[
    "lambda_expression",
    "anonymous_method_expression",
    "arrow_expression_clause",
    "query_expression",
];

const TYPES: &[&str] = &[
    "class_declaration",
    "struct_declaration",
    "record_declaration",
    "interface_declaration",
];

fn is_field(parent: Node, field: &str, child: Node) -> bool {
    parent
        .child_by_field_name(field)
        .is_some_and(|n| n.id() == child.id())
}

fn within(outer: Node, inner: Node) -> bool {
    outer.start_byte() <= inner.start_byte() && inner.end_byte() <= outer.end_byte()
}

/// Whether an `else` after `stmt` would go with an `if` put in front of it.
fn takes_else(stmt: Node) -> bool {
    let mut inner = stmt;
    while let Some(p) = inner.parent() {
        if is_field(p, "consequence", inner) && p.child_by_field_name("alternative").is_some() {
            return true;
        }
        // Only while `inner` ends a statement that is not a block.
        if !p.kind().ends_with("_statement") || p.end_byte() != inner.end_byte() {
            return false;
        }
        inner = p;
    }
    false
}

fn any(n: Node, f: &dyn Fn(Node) -> bool) -> bool {
    if f(n) {
        return true;
    }
    let mut c = n.walk();
    let found = n.named_children(&mut c).any(|child| any(child, f));
    found
}

impl Outliner<'_> {
    /// The byte offset of a position (UTF-16 columns).
    fn offset(&self, p: Position) -> Option<usize> {
        let start = *self.line_starts.get(p.line as usize)?;
        let mut units = 0;
        for (i, c) in self.text[start..].char_indices() {
            if units >= p.character || c == '\n' {
                return Some(start + i);
            }
            units += c.len_utf16() as u32;
        }
        Some(self.text.len())
    }

    /// Names and members of names: evaluating it twice changes nothing.
    fn repeatable(&self, e: Node) -> bool {
        match e.kind() {
            "identifier" => true,
            "member_access_expression" => {
                e.child_by_field_name("name")
                    .is_some_and(|n| n.kind() == "identifier")
                    && e.child_by_field_name("expression")
                        .is_some_and(|x| self.repeatable(x))
            }
            _ => matches!(self.text(e), "this" | "base"),
        }
    }

    /// The expression whose name is at `at`, if it is used where null would matter.
    fn checked_expression<'t>(&self, root: Node<'t>, at: usize) -> Option<Node<'t>> {
        let id = [(at, at + 1), (at.saturating_sub(1), at)]
            .into_iter()
            .filter(|&(_, end)| end <= self.text.len())
            .filter_map(|(a, b)| root.named_descendant_for_byte_range(a, b))
            .find(|n| n.kind() == "identifier")?;
        let parent = id.parent()?;
        let e = if parent.kind() == "member_access_expression" && is_field(parent, "name", id) {
            parent
        } else {
            id
        };
        let user = e.parent()?;
        let used = match user.kind() {
            "member_access_expression" | "element_access_expression" => {
                is_field(user, "expression", e)
            }
            "foreach_statement" => is_field(user, "right", e),
            // Not `ref x`, `out x` or `name: x`.
            "argument" => {
                user.byte_range() == e.byte_range()
                    && !user
                        .parent()
                        .and_then(|args| args.parent())
                        .and_then(|call| call.child_by_field_name("function"))
                        .is_some_and(|f| self.text(f) == "nameof")
            }
            _ => false,
        };
        (used && self.repeatable(e)).then_some(e)
    }

    /// What `e` is declared with in the types and the member around it.
    fn declared_type(&self, e: Node) -> Option<String> {
        let mut scopes = vec![];
        let mut inner = e;
        while let Some(n) = inner.parent() {
            if TYPES.contains(&n.kind()) {
                // The member `e` is in, then the members of its type.
                scopes.push(self.members_scope(n.child_by_field_name("body")?));
            } else if n.parent().is_some_and(|p| p.kind() == "declaration_list")
                && n.kind() != "namespace_declaration"
            {
                scopes.push(self.locals_scope(n));
            }
            inner = n;
        }
        scopes.reverse();
        self.type_of(e, &scopes)
    }

    fn compact(&self, n: Node) -> String {
        self.text(n).split_whitespace().collect()
    }

    /// Whether `cond` being `truth` means `x` is not null.
    fn proves(&self, cond: Node, x: &str, truth: bool) -> bool {
        // `this.x` is `x`.
        let c = self.compact(cond).replace("this.", "");
        let x = x.trim_start_matches("this.");
        let (split, forms) = if truth {
            (
                "&&",
                [
                    format!("{x}!=null"),
                    format!("null!={x}"),
                    format!("{x}isnotnull"),
                    x.to_string(),
                ],
            )
        } else {
            (
                "||",
                [
                    format!("{x}==null"),
                    format!("null=={x}"),
                    format!("{x}isnull"),
                    format!("!{x}"),
                ],
            )
        };
        let c = c
            .strip_prefix('(')
            .and_then(|c| c.strip_suffix(')'))
            .filter(|c| !c.contains(['(', ')']))
            .unwrap_or(&c);
        if c.contains(if truth { "||" } else { "&&" }) {
            return false;
        }
        c.split(split).any(|p| forms.iter().any(|f| f == p))
    }

    /// Whether `x` may get another value between `from` and `e`.
    fn reassigned(&self, within: Node, x: &str, from: usize, e: Node) -> bool {
        let name = x.trim_start_matches("this.");
        any(within, &|n| {
            if n.start_byte() < from || n.end_byte() > e.start_byte() {
                return false;
            }
            let target = match n.kind() {
                "assignment_expression" => n.child_by_field_name("left").map(|l| self.compact(l)),
                "argument" => ["ref ", "out "]
                    .iter()
                    .find_map(|p| self.text(n).strip_prefix(p))
                    .map(|t| t.split_whitespace().collect()),
                _ => None,
            };
            target.is_some_and(|t| {
                let t = t.trim_start_matches("this.");
                // `a = …` changes `a.b` too.
                t == name || name.strip_prefix(t).is_some_and(|r| r.starts_with('.'))
            })
        })
    }

    /// Whether the code around `e` already checks it.
    fn already_checked(&self, e: Node, x: &str) -> bool {
        let mut inner = e;
        while let Some(n) = inner.parent() {
            match n.kind() {
                "if_statement" | "while_statement" | "conditional_expression" => {
                    if let Some(cond) = n.child_by_field_name("condition") {
                        let body = is_field(n, "consequence", inner) || is_field(n, "body", inner);
                        let other = is_field(n, "alternative", inner);
                        if ((body && self.proves(cond, x, true))
                            || (other && self.proves(cond, x, false)))
                            && !self.reassigned(n, x, cond.end_byte(), e)
                        {
                            return true;
                        }
                    }
                }
                "binary_expression" if is_field(n, "right", inner) => {
                    let op = n.child_by_field_name("operator").map(|o| self.text(o));
                    let left = n.child_by_field_name("left");
                    if left.is_some_and(|l| {
                        (op == Some("&&") && self.proves(l, x, true))
                            || (op == Some("||") && self.proves(l, x, false))
                    }) {
                        return true;
                    }
                }
                "block" => {
                    let mut before = inner.prev_named_sibling();
                    while let Some(s) = before {
                        if s.kind() == "if_statement"
                            && s.child_by_field_name("condition")
                                .is_some_and(|c| self.proves(c, x, false))
                            && s.child_by_field_name("consequence")
                                .is_some_and(|c| self.leaves(c))
                            && !self.reassigned(n, x, s.end_byte(), e)
                        {
                            return true;
                        }
                        before = s.prev_named_sibling();
                    }
                }
                _ => {}
            }
            inner = n;
        }
        false
    }

    fn leaves(&self, s: Node) -> bool {
        match s.kind() {
            "block" => s
                .named_child(s.named_child_count().saturating_sub(1) as u32)
                .is_some_and(|last| self.leaves(last)),
            "return_statement" | "throw_statement" | "continue_statement" | "break_statement" => {
                true
            }
            "yield_statement" => self.compact(s) == "yieldbreak;",
            _ => false,
        }
    }

    /// Whether `stmt` itself declares `name` (a check before it could not see it).
    fn declares(&self, stmt: Node, name: &str) -> bool {
        any(stmt, &|n| {
            matches!(
                n.kind(),
                "variable_declarator"
                    | "declaration_expression"
                    | "declaration_pattern"
                    | "recursive_pattern"
                    | "var_pattern"
                    | "parenthesized_variable_designation"
                    | "catch_declaration"
            ) && any(n, &|d| {
                d.kind() == "identifier"
                    && self.text(d) == name
                    && d.parent().is_some_and(|p| {
                        is_field(p, "name", d) && p.kind() != "member_access_expression"
                    })
            })
        })
    }

    /// Whether `n` uses `x`.
    fn uses(&self, n: Node, x: &str) -> bool {
        any(n, &|m| {
            matches!(m.kind(), "identifier" | "member_access_expression")
                && self.compact(m) == x
                && !m.parent().is_some_and(|p| {
                    p.kind() == "member_access_expression" && is_field(p, "name", m)
                })
        })
    }

    /// The part of a condition the check goes in front of: the operand of
    /// `&&` and `||` that `e` is in, when that covers every use of `x`.
    fn operand<'t>(&self, cond: Node<'t>, e: Node, x: &str) -> Node<'t> {
        let op = cond.child_by_field_name("operator").map(|o| self.text(o));
        if cond.kind() == "parenthesized_expression" {
            return match cond.named_child(0) {
                Some(inner) if inner.kind() == "binary_expression" => {
                    let found = self.operand(inner, e, x);
                    // All of it: before the parentheses.
                    if found.id() == inner.id() {
                        cond
                    } else {
                        found
                    }
                }
                _ => cond,
            };
        }
        let (Some(l), Some(r)) = (
            cond.child_by_field_name("left"),
            cond.child_by_field_name("right"),
        ) else {
            return cond;
        };
        let (mine, other) = if within(l, e) { (l, r) } else { (r, l) };
        match op {
            Some("&&" | "||") if !self.uses(other, x) => self.operand(mine, e, x),
            _ => cond,
        }
    }

    /// The statement leaving the loop's turn or the member around `stmt`.
    fn exit(&self, stmt: Node) -> Option<String> {
        let mut inner = stmt;
        while let Some(n) = inner.parent() {
            match n.kind() {
                "for_statement" | "foreach_statement" | "while_statement" | "do_statement" => {
                    return Some("continue;".into());
                }
                "finally_clause" => return None,
                "constructor_declaration" | "destructor_declaration" => {
                    return Some("return;".into());
                }
                "accessor_declaration" => {
                    let set = n
                        .child_by_field_name("name")
                        .is_some_and(|a| self.text(a) != "get");
                    return Some(self.return_for(n, set));
                }
                "method_declaration" | "local_function_statement" => {
                    // An `out` parameter must be assigned first.
                    let out = n
                        .child_by_field_name("parameters")
                        .is_some_and(|p| any(p, &|x| self.text(x).starts_with("out ")));
                    if out {
                        return None;
                    }
                    let returns = n
                        .child_by_field_name("returns")
                        .or_else(|| n.child_by_field_name("type"))?;
                    let returns = self.type_text(returns);
                    let mut c = n.walk();
                    let is_async = n
                        .children(&mut c)
                        .any(|m| m.kind() == "modifier" && self.text(m) == "async");
                    let name = super::simple_type(&returns);
                    let task = matches!(name, "Task" | "ValueTask" | "UniTask" | "Awaitable");
                    if task && !is_async {
                        return None;
                    }
                    let nothing = returns == "void"
                        || name == "UniTaskVoid"
                        || (task && !returns.contains('<'));
                    if returns == "bool" {
                        return Some("return false;".into());
                    }
                    return Some(self.return_for(n, nothing));
                }
                "compilation_unit" | "indexer_declaration" | "operator_declaration" => {
                    return None;
                }
                // The lambda's return type is not known.
                k if BARRIERS.contains(&k) => return None,
                _ => {}
            }
            inner = n;
        }
        None
    }

    fn return_for(&self, member: Node, nothing: bool) -> String {
        fn yields(n: Node) -> bool {
            let mut c = n.walk();
            let found = n.named_children(&mut c).any(|x| {
                x.kind() == "yield_statement"
                    || (x.kind() != "local_function_statement"
                        && !BARRIERS.contains(&x.kind())
                        && yields(x))
            });
            found
        }
        if yields(member) {
            "yield break;"
        } else if nothing {
            "return;"
        } else {
            "return default;"
        }
        .into()
    }

    pub(super) fn null_check(&self, root: Node, at: Position, unit: &str) -> Option<NullCheck> {
        let e = self.checked_expression(root, self.offset(at)?)?;
        let x = self.compact(e);
        let x = x.as_str();

        // The statement `e` is in.
        let mut stmt = e;
        while !stmt.kind().ends_with("_statement") {
            stmt = stmt.parent()?;
            if BARRIERS.contains(&stmt.kind()) || TYPES.contains(&stmt.kind()) {
                return None;
            }
        }
        let kind = stmt.kind();
        if matches!(
            kind,
            "global_statement" | "local_function_statement" | "do_statement"
        ) {
            return None;
        }
        let root_name = x
            .split('.')
            .find(|p| !matches!(p.trim(), "this" | "base"))?;
        let root_name = root_name.trim();
        if self.declares(stmt, root_name) || self.already_checked(e, x) {
            return None;
        }
        let parent = stmt.parent()?;
        let in_block = matches!(parent.kind(), "block" | "switch_section" | "switch_body");

        let start = stmt.start_position();
        let line_start = self.line_starts[start.row];
        let head = &self.text[line_start..stmt.start_byte()];
        let own_line = head.trim().is_empty();
        let indent: String = head.chars().take_while(|c| c.is_whitespace()).collect();
        let eol = if self.text.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        let at_start = Range {
            start: self.position(start),
            end: self.position(start),
        };
        let mut fixes = vec![];
        let mut add = |code: String, range: Range, text: String| {
            fixes.push(NullCheckFix {
                title: format!("Check '{x}' for null: {code}"),
                range,
                text,
            })
        };

        let condition = stmt
            .child_by_field_name("condition")
            .filter(|c| matches!(kind, "if_statement" | "while_statement") && within(*c, e));
        if let Some(cond) = condition {
            // Names the condition declares are set when it is true; a negated
            // one is used for them after it, and the check would skip that.
            let negated = self.compact(cond).contains('!') || self.text(cond).contains(" not ");
            let declares = any(cond, &|n| {
                matches!(
                    n.kind(),
                    "declaration_expression"
                        | "declaration_pattern"
                        | "recursive_pattern"
                        | "var_pattern"
                )
            });
            let operand = self.operand(cond, e, x);
            if !(negated && declares) {
                let op = operand
                    .child_by_field_name("operator")
                    .map(|o| self.text(o));
                let loose = matches!(
                    operand.kind(),
                    "conditional_expression" | "assignment_expression" | "lambda_expression"
                ) || matches!(op, Some("||" | "??"));
                let old = self.text(operand);
                let mut text = if loose {
                    format!("{x} != null && ({old})")
                } else {
                    format!("{x} != null && {old}")
                };
                // `(x != null && x.On) || b`, for the reader.
                let or = operand.id() != cond.id()
                    && operand.parent().is_some_and(|p| {
                        p.child_by_field_name("operator").map(|o| self.text(o)) == Some("||")
                    });
                if or {
                    text = format!("({text})");
                }
                add(format!("{x} != null && …"), self.range(operand), text);
            }
        } else if !matches!(
            kind,
            // What they declare, or the return, must stay reachable.
            "local_declaration_statement"
                | "return_statement"
                | "throw_statement"
                | "labeled_statement"
        ) && !any(stmt, &|n| {
            kind == "expression_statement"
                && matches!(n.kind(), "declaration_expression" | "declaration_pattern")
        }) && !takes_else(stmt)
            // The end of the member, reached only when null: nothing would be returned.
            && !(matches!(
                kind,
                "using_statement" | "lock_statement" | "switch_statement" | "fixed_statement"
            ) && any(stmt, &|n| {
                n.kind() == "return_statement"
                    && self.compact(n) != "return;"
            }))
        {
            let code = format!("if ({x} != null)");
            let body = self.text(stmt);
            if !body.contains('\n') {
                add(code.clone(), at_start, format!("{code} "));
            } else if own_line
                && !any(stmt, &|n| {
                    // Indenting these would change them.
                    n.kind().starts_with("preproc")
                        || (super::STRING_KINDS.contains(&n.kind()) && self.text(n).contains('\n'))
                })
            {
                let lines: Vec<String> = body
                    .split('\n')
                    .map(|l| l.trim_end_matches('\r'))
                    .enumerate()
                    .map(|(i, l)| match l {
                        "" => String::new(),
                        _ if i == 0 => format!("{indent}{unit}{l}"),
                        _ => format!("{unit}{l}"),
                    })
                    .collect();
                let text = format!(
                    "{code}{eol}{indent}{{{eol}{}{eol}{indent}}}",
                    lines.join(eol)
                );
                add(code, self.range(stmt), text);
            }
        }
        if in_block && kind != "while_statement" {
            if let Some(exit) = self.exit(stmt) {
                let code = format!("if ({x} == null) {exit}");
                let gap = if own_line {
                    format!("{eol}{indent}")
                } else {
                    " ".into()
                };
                add(code.clone(), at_start, format!("{code}{gap}"));
            }
        }
        (!fixes.is_empty()).then(|| NullCheck {
            expression: x.into(),
            type_name: self.declared_type(e),
            fixes,
        })
    }
}

/// The null checks offered at a position of C# source; `unit` is one indentation.
pub fn csharp_null_check(text: &str, at: Position, unit: &str) -> Option<NullCheck> {
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&tree_sitter_c_sharp::LANGUAGE.into())
        .ok()?;
    let tree = parser.parse(text, None)?;
    let line_starts = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(i, _)| i + 1))
        .collect();
    Outliner { text, line_starts }.null_check(tree.root_node(), at, unit)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The check at `|`, and the source after each fix.
    fn run(marked: &str) -> Option<(NullCheck, Vec<String>)> {
        // (`||` is the operator.)
        let hidden = marked.replace("||", "\0\0");
        let at = hidden.find('|').unwrap();
        let src = hidden.replacen('|', "", 1).replace('\0', "|");
        let line = src[..at].matches('\n').count() as u32;
        let col = src[..at].rsplit('\n').next().unwrap();
        let character = col.encode_utf16().count() as u32;
        let check = csharp_null_check(&src, Position { line, character }, "    ")?;
        let o = Outliner {
            text: &src,
            line_starts: std::iter::once(0)
                .chain(src.match_indices('\n').map(|(i, _)| i + 1))
                .collect(),
        };
        let after = check
            .fixes
            .iter()
            .map(|f| {
                let (a, b) = (
                    o.offset(f.range.start).unwrap(),
                    o.offset(f.range.end).unwrap(),
                );
                format!("{}{}{}", &src[..a], f.text, &src[b..])
            })
            .collect();
        Some((check, after))
    }

    /// The same in the body of a method of a class with a field `x`.
    fn body(head: &str, code: &str) -> Vec<String> {
        let wrap =
            |c: &str| format!("class A {{\n[SerializeField] private T x;\n{head} {{\n{c}\n}}\n}}");
        let prefix = wrap("\0").split('\0').next().unwrap().len();
        run(&wrap(code)).map_or(vec![], |(_, after)| {
            after
                .iter()
                .map(|a| a[prefix..a.len() - "\n}\n}".len()].to_string())
                .collect()
        })
    }

    #[test]
    fn checks_a_serialized_field() {
        let src = "class A : B\r\n{\r\n    [SerializeField] private TMPro.TMP_Text subText;\r\n\r\n    public override void SetContent(string content)\r\n    {\r\n        text.text = content; /* é */\r\n        sub|Text.text = content;\r\n    }\r\n}\r\n";
        let (check, after) = run(src).unwrap();
        assert_eq!(check.expression, "subText");
        assert_eq!(check.type_name.as_deref(), Some("TMPro.TMP_Text"));
        let titles: Vec<_> = check.fixes.iter().map(|f| f.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Check 'subText' for null: if (subText != null)",
                "Check 'subText' for null: if (subText == null) return;"
            ]
        );
        assert!(after[0].contains("\r\n        if (subText != null) subText.text = content;\r\n"));
        assert!(after[1].contains(
            "\r\n        if (subText == null) return;\r\n        subText.text = content;\r\n"
        ));
        // At either end of the name; not on the member that is set.
        assert!(run(&src.replace("sub|Text.", "|subText.")).is_some());
        assert!(run(&src.replace("sub|Text.", "subText|.")).is_some());
        assert!(run(&src.replace("sub|Text.text", "subText.te|xt")).is_none());
        // Inherited: no type here.
        let inherited = run(&src
            .replace("sub|", "sub")
            .replace("text.text", "te|xt.text"))
        .unwrap();
        assert_eq!(inherited.0.type_name, None);
    }

    #[test]
    fn wraps_several_lines_in_a_block() {
        assert_eq!(
            body("void F()", "  x|.Go(\n    1);")[0],
            "  if (x != null)\n  {\n      x.Go(\n        1);\n  }"
        );
        assert_eq!(
            body("void F()", "  x|.Go(@\"a\nb\");"),
            ["  if (x == null) return;\n  x.Go(@\"a\nb\");"]
        );
    }

    #[test]
    fn leaves_the_way_the_member_allows() {
        let exit = |head: &str, code: &str| body(head, code).pop().unwrap_or_default();
        assert_eq!(
            exit("bool F()", "return x|.On;"),
            "if (x == null) return false;\nreturn x.On;"
        );
        assert_eq!(
            exit("int F()", "var y = x|.N;\nreturn y;"),
            "if (x == null) return default;\nvar y = x.N;\nreturn y;"
        );
        assert_eq!(
            exit("IEnumerator F()", "x|.Go();\nyield return null;"),
            "if (x == null) yield break;\nx.Go();\nyield return null;"
        );
        assert_eq!(
            exit("async Task F()", "await x|.Go();"),
            "if (x == null) return;\nawait x.Go();"
        );
        assert_eq!(
            exit("void F()", "foreach (var i in l) {\nx|.Go(i);\n}"),
            "foreach (var i in l) {\nif (x == null) continue;\nx.Go(i);\n}"
        );
        // Only the wrap: a Task must not be null, an out parameter must be set, a lambda's type is unknown.
        assert_eq!(body("Task F()", "x|.Go();\nreturn t;").len(), 1);
        assert_eq!(body("void F(out int i)", "x|.Go();\ni = 1;").len(), 1);
        assert_eq!(
            body("void F()", "Run(() => {\nx|.Go();\n});"),
            ["Run(() => {\nif (x != null) x.Go();\n});"]
        );
    }

    #[test]
    fn adds_to_a_condition() {
        assert_eq!(
            body("void F()", "if (x|.On || b) { }"),
            [
                "if ((x != null && x.On) || b) { }",
                "if (x == null) return;\nif (x.On || b) { }"
            ]
        );
        assert_eq!(
            body("void F()", "if (b) { }\nelse if (!x|.On) { }"),
            ["if (b) { }\nelse if (x != null && !x.On) { }"]
        );
    }

    #[test]
    fn checks_only_the_operand_that_needs_it() {
        let first = |code: &str| body("void F()", code).remove(0);
        assert_eq!(
            first("if (b || x|.On) { }"),
            "if (b || (x != null && x.On)) { }"
        );
        assert_eq!(
            first("if (b && x|.On) { }"),
            "if (b && x != null && x.On) { }"
        );
        assert_eq!(
            first("if (b && x|.N > 1 && c) { }"),
            "if (b && x != null && x.N > 1 && c) { }"
        );
        assert_eq!(
            first("if (b && (c || x|.On)) { }"),
            "if (b && (c || (x != null && x.On))) { }"
        );
        assert_eq!(
            first("if (x.On || x|.Off) { }"),
            "if (x != null && (x.On || x.Off)) { }"
        );
        assert_eq!(
            first("if (x.On && x|.Off) { }"),
            "if (x != null && x.On && x.Off) { }"
        );
        assert_eq!(
            first("if (x|.On && x.Off) { }"),
            "if (x != null && x.On && x.Off) { }"
        );
        assert_eq!(
            first("if (b && (x|.On || x.Off)) { }"),
            "if (b && x != null && (x.On || x.Off)) { }"
        );
        assert_eq!(
            first("if (x|.On ? b : c) { }"),
            "if (x != null && (x.On ? b : c)) { }"
        );
        assert_eq!(
            first("while (x|.Next()) { }"),
            "while (x != null && x.Next()) { }"
        );
        // `y` must be set after the `if`.
        assert_eq!(
            body("void F()", "if (!x|.Get(out var y)) return;\ny.Go();"),
            ["if (x == null) return;\nif (!x.Get(out var y)) return;\ny.Go();"]
        );
    }

    #[test]
    fn keeps_the_code_compiling() {
        // An `else` further out; a returning block at the end; what a pattern declares.
        assert_eq!(
            body(
                "void F()",
                "if (b)\nforeach (var i in l) x|.Go();\nelse Stop();"
            ),
            [] as [&str; 0]
        );
        assert_eq!(body("int F()", "using (x|.Open()) { return 1; }").len(), 1);
        assert_eq!(body("void F()", "using (x|.Open()) { Go(); }").len(), 2);
        assert_eq!(
            body("void F()", "if (o is { } x && x|.On) { }"),
            [] as [&str; 0]
        );
        assert_eq!(body("void F()", "try { } finally { x|.Go(); }").len(), 1);
        assert_eq!(
            body("void F()", "var y = x|\n  .Go();")[0],
            "if (x == null) return;\nvar y = x\n  .Go();"
        );
        assert_eq!(
            body("int P", "get { return x|.N; }"),
            ["get { if (x == null) return default; return x.N; }"]
        );
        assert_eq!(
            body("int P", "set { x|.N = value; }")[1],
            "set { if (x == null) return; x.N = value; }"
        );
        assert_eq!(
            body("A()", "x|.Go();")[1],
            "if (x == null) return;\nx.Go();"
        );
        assert_eq!(
            body("void F()", "switch (k) {\ncase 1:\n  x|.Go();\n  break;\n}")[1],
            "switch (k) {\ncase 1:\n  if (x == null) return;\n  x.Go();\n  break;\n}"
        );
    }

    #[test]
    fn a_check_ends_where_the_value_changes() {
        for (code, n) in [
            ("if (x != null) { x = Get(); x|.Go(); }", 2),
            ("if (x == null) return;\nGet(out x);\nx|.Go();", 2),
            ("if (x == null) return;\ny = Get();\nx|.Go();", 0),
            ("if (this.x == null) return;\nx|.Go();", 0),
            ("if (x == null) return;\nthis.x|.Go();", 0),
        ] {
            assert_eq!(body("void F()", code).len(), n, "{code}");
        }
    }

    #[test]
    fn checks_other_uses() {
        assert_eq!(body("void F()", "foreach (var i in x|) { }").len(), 2);
        assert_eq!(body("void F()", "Go(x|);").len(), 2);
        assert_eq!(
            body("void F()", "this.x|.Go();")[0],
            "if (this.x != null) this.x.Go();"
        );
        assert_eq!(
            body("void F()", "if (b) x|.Go();\nelse Stop();"),
            [] as [&str; 0]
        );
        for none in [
            "Go(ref x|);",
            "Go(nameof(x|));",
            "x|?.Go();",
            "x|= y;",
            "x.Go|();",
            "Run(() => x|.Go());",
            "for (var n = h; n|.ok; ) { }",
            "if (o is T t && t|.ok) { }",
            "if (o is T t && t.ok && t|.b) { }",
        ] {
            assert_eq!(body("void F()", none), [] as [&str; 0], "{none}");
        }
    }

    #[test]
    fn not_when_already_checked() {
        for none in [
            "if (x != null) x|.Go();",
            "if (b && x != null) {\nx|.Go();\n}",
            "if (x) { x|.Go(); }",
            "if (x == null) return;\nx|.Go();",
            "if (!x) {\nreturn;\n}\nif (b) { x|.Go(); }",
            "if (x != null && x|.On) { }",
            "if (x == null) { }\nelse { x|.Go(); }",
        ] {
            assert_eq!(body("void F()", none), [] as [&str; 0], "{none}");
        }
        for some in [
            "if (xx != null) { x|.Go(); }",
            "if (b || x != null) { x|.Go(); }",
            "if (x == null) Log();\nx|.Go();",
        ] {
            assert_eq!(body("void F()", some).len(), 2, "{some}");
        }
    }
}
