use std::collections::{HashMap, HashSet, VecDeque};

use crate::error::NodeError;
use crate::error::ParseError;
use crate::lexer::{Item, ItemType, Lexer};
use crate::node::*;
use crate::utils::*;

/// Length of the span running from `start` to `end`.
///
/// Tokens are consumed strictly left to right, and backing up never rewinds a
/// recorded position, so `end` never precedes `start`.
fn span_from_to(start: Pos, end: Pos) -> usize {
    debug_assert!(end >= start, "node ends before it starts");
    end - start
}

/// A list spans from its first child to the end of its last, which is only known once
/// appending is done.
fn finish_list(mut list: ListNode) -> ListNode {
    // Every branch holds a list, so the spare room would add up.
    list.nodes.shrink_to_fit();
    match list.nodes.last() {
        // A branch's own length stops at its pipeline, so its extent -- which runs
        // through its `{{end}}` -- is what the list has to measure against.
        Some(last) => {
            let end = last.extent();
            list.finish(end)
        }
        None => list,
    }
}

/// How deeply `{{if}}`, `{{range}}`, `{{with}}`, `{{block}}` and `{{define}}` may
/// nest.
///
/// The parser is recursive descent, so each level costs stack, and running out of it
/// aborts the process instead of returning an error -- which no template, least of
/// all an untrusted one, should be able to do. Without a cap, a few hundred levels of
/// `{{if}}` in under 10 KiB of source was enough.
///
/// Measured here, a level costs roughly 4 KiB in a release build and 20 KiB in a
/// debug one, so this limit holds on Rust's default stacks -- 8 MiB for the main
/// thread, 2 MiB for a spawned one, where a debug build manages 64 levels and fails
/// at 70. It cannot hold for an arbitrarily small stack: a 256 KiB thread overflows at
/// 16 levels in a debug build. That is inherent to recursive descent rather than
/// something a constant can fix. Real templates nest a handful of levels; Go needs no
/// limit because goroutine stacks grow on demand.
///
/// Parentheses and `{{else if}}` share this budget, see `NESTING_BUDGET`.
const MAX_PARSE_DEPTH: usize = 64;

// Bodies are not the only recursion: parentheses and `{{else if}}` descend too. All
// three draw on one budget, because their stack frames add up, and each is charged
// roughly what it costs on the stack: a debug build on a 2 MiB thread overflows at
// about 69 bodies, 113 parentheses or 208 `else if` branches.
const BODY_COST: usize = 3;
const PAREN_COST: usize = 2;
const ELSE_IF_COST: usize = 1;
const NESTING_BUDGET: usize = MAX_PARSE_DEPTH * BODY_COST;

pub struct Parser {
    name: String,
    pub funcs: HashSet<String>,
    lex: Option<Lexer>,
    line: usize,
    col: usize,
    len: usize,
    token: VecDeque<Item>,
    peek_count: usize,
    pub tree_set: HashMap<String, Tree>,
    tree_id: TreeId,
    tree: Option<Tree>,
    tree_stack: VecDeque<Tree>,
    max_tree_id: TreeId,
    nesting_spent: usize,
    /// How many `{{range}}` bodies enclose what is being parsed. `{{break}}` and
    /// `{{continue}}` are refused at zero, which is what makes them lexically scoped:
    /// one inside a `{{define}}` called from a range is still outside a range.
    range_depth: usize,
    /// The `range_depth` of each enclosing template, saved while a `{{define}}` or
    /// `{{block}}` body is parsed as its own tree.
    enclosing_range_depth: Vec<usize>,
}

pub struct Tree {
    name: String,
    id: TreeId,
    pub root: Option<Nodes>,
    vars: Vec<String>,
    /// How often each name stands in `vars`, so that looking one up does not scan
    /// them all.
    declared: HashMap<String, usize>,
}

impl Parser {
    pub fn new(name: String) -> Parser {
        Parser {
            name,
            funcs: HashSet::new(),
            lex: None,
            line: 0,
            col: 0,
            len: 0,
            token: VecDeque::new(),
            peek_count: 0,
            tree_set: HashMap::new(),
            tree_id: 0,
            tree: None,
            tree_stack: VecDeque::new(),
            max_tree_id: 0,
            nesting_spent: 0,
            range_depth: 0,
            enclosing_range_depth: Vec::new(),
        }
    }
}

impl Tree {
    fn new(name: String, id: TreeId) -> Tree {
        Tree {
            name,
            id,
            root: None,
            vars: vec![],
            declared: HashMap::new(),
        }
    }

    /// Whether there is nothing in it but white space, Go's `IsEmptyTree`.
    pub(crate) fn is_empty(&self) -> Result<bool, NodeError> {
        self.root.as_ref().map_or(Ok(true), Nodes::is_empty_tree)
    }

    fn push_var(&mut self, name: String) {
        *self.declared.entry(name.clone()).or_default() += 1;
        self.vars.push(name);
    }

    pub fn pop_vars(&mut self, n: usize) {
        for name in self.vars.drain(n.min(self.vars.len())..) {
            if let Some(count) = self.declared.get_mut(&name) {
                *count -= 1;
                if *count == 0 {
                    self.declared.remove(&name);
                }
            }
        }
    }
}

pub fn parse(
    name: String,
    text: String,
    funcs: HashSet<String>,
) -> Result<HashMap<String, Tree>, ParseError> {
    let mut p = Parser::new(name);
    p.funcs = funcs;
    p.lex = Some(Lexer::new(text));
    p.parse_tree()?;
    Ok(p.tree_set)
}

impl Parser {
    fn next_from_lex(&mut self) -> Option<Item> {
        match self.lex {
            Some(ref mut l) => l.next(),
            None => None,
        }
    }

    fn backup(&mut self, t: Item) {
        self.token.push_front(t);
        self.peek_count += 1;
    }

    fn backup2(&mut self, t0: Item, t1: Item) {
        self.token.push_front(t1);
        self.token.push_front(t0);
        self.peek_count += 2;
    }

    fn backup3(&mut self, t0: Item, t1: Item, t2: Item) {
        self.token.push_front(t2);
        self.token.push_front(t1);
        self.token.push_front(t0);
        self.peek_count += 3;
    }

    fn next_must(&mut self, context: &str) -> Result<Item, ParseError> {
        self.next()
            .ok_or_else(|| self.error_msg(&format!("unexpected end in {}", context)))
    }

    fn next_non_space(&mut self) -> Option<Item> {
        self.find(|c| c.typ != ItemType::ItemSpace)
    }

    fn next_non_space_must(&mut self, context: &str) -> Result<Item, ParseError> {
        self.next_non_space()
            .ok_or_else(|| self.unexpected("end", context))
    }

    fn peek_non_space_must(&mut self, context: &str) -> Result<&Item, ParseError> {
        if let Some(t) = self.next_non_space() {
            self.backup(t);
            return Ok(self.token.front().unwrap());
        }
        self.error(&format!("unexpected end in {}", context))
    }

    fn peek(&mut self) -> Option<&Item> {
        if let Some(t) = self.next() {
            self.backup(t);
            return self.token.front();
        }
        None
    }

    fn peek_must(&mut self, context: &str) -> Result<&Item, ParseError> {
        if let Some(t) = self.next_non_space() {
            self.backup(t);
            return Ok(self.token.front().unwrap());
        }
        self.error(&format!("unexpected end in {}", context))
    }

    fn start_parse(&mut self, name: String, id: TreeId) {
        if let Some(t) = self.tree.take() {
            self.tree_stack.push_back(t);
        }
        // A `{{define}}` or `{{block}}` body is its own template, so a `{{break}}` in
        // it is outside any `{{range}}` even when the construct sits inside one.
        self.enclosing_range_depth.push(self.range_depth);
        self.range_depth = 0;
        self.tree_id = id;
        let t = Tree::new(name, id);
        self.tree = Some(t);
    }

    fn stop_parse(&mut self) -> Result<(), ParseError> {
        self.range_depth = self.enclosing_range_depth.pop().unwrap_or(0);
        self.add_to_tree_set()?;
        self.tree = self.tree_stack.pop_back();
        self.tree_id = self.tree.as_ref().map(|t| t.id).unwrap_or(0);
        Ok(())
    }

    // top level parser
    fn parse_tree(&mut self) -> Result<(), ParseError> {
        let name = self.name.clone();
        self.start_parse(name, 1);
        self.parse()?;
        self.stop_parse()?;
        Ok(())
    }

    fn add_tree(&mut self, name: String, t: Tree) {
        self.tree_set.insert(name, t);
    }

    fn error<T>(&self, msg: &str) -> Result<T, ParseError> {
        Err(self.error_msg(msg))
    }

    fn error_msg(&self, msg: &str) -> ParseError {
        let name = if let Some(t) = self.tree.as_ref() {
            &t.name
        } else {
            &self.name
        };
        ParseError::with_context(name, self.line, self.col, self.len, msg)
    }

    fn expect(&mut self, expected: &ItemType, context: &str) -> Result<Item, ParseError> {
        let token = self.next_non_space_must(context)?;
        if token.typ != *expected {
            return Err(self.unexpected(&token, context));
        }
        Ok(token)
    }

    fn unexpected(
        &self,
        token: impl std::fmt::Display,
        context: impl std::fmt::Display,
    ) -> ParseError {
        self.error_msg(&format!("unexpected {} in {}", token, context))
    }

    fn add_var(&mut self, name: String) -> Result<(), ParseError> {
        let mut tree = self.tree.take().ok_or_else(|| self.error_msg("no tree"))?;
        tree.push_var(name);
        self.tree = Some(tree);
        Ok(())
    }

    fn add_to_tree_set(&mut self) -> Result<(), ParseError> {
        let tree = self.tree.take().ok_or_else(|| self.error_msg("no tree"))?;
        // Go's `add`: a definition without content gives way to one with, in either
        // order, and two with content are an error.
        if let Some(old) = self.tree_set.get(tree.name.as_str()) {
            if !old.is_empty()? {
                if tree.is_empty()? {
                    return Ok(());
                }
                let err = format!("template multiple definitions of template {}", tree.name);
                return self.error(&err);
            }
        }
        self.add_tree(tree.name.clone(), tree);
        Ok(())
    }

    fn has_func(&self, name: &str) -> bool {
        self.funcs.contains(name)
    }

    fn parse(&mut self) -> Result<(), ParseError> {
        if self.tree.is_none() {
            return self.error("no tree");
        }
        let id = self.tree_id;
        let mut t = match self.next() {
            None => return self.error(&format!("unable to peek for tree {}", id)),
            Some(t) => t,
        };
        if let Some(tree) = self.tree.as_mut() {
            tree.root = Some(Nodes::List(ListNode::new(
                t.pos,
                t.line,
                t.col,
                t.val.len(),
            )));
        }
        while t.typ != ItemType::ItemEOF {
            if t.typ == ItemType::ItemLeftDelim {
                let nns = self.next_non_space();
                match nns {
                    Some(ref item) if item.typ == ItemType::ItemDefine => {
                        self.parse_definition()?;
                        t = match self.next() {
                            None => return self.error(&format!("unable to peek for tree {}", id)),
                            Some(t) => t,
                        };
                        continue;
                    }
                    _ => {}
                };
                if let Some(t2) = nns {
                    self.backup2(t, t2);
                } else {
                    self.backup(t);
                }
            } else {
                self.backup(t);
            }
            let node = match self.text_or_action() {
                Ok(Nodes::Else(node)) => return self.error(&format!("unexpected {}", node)),
                Ok(Nodes::End(node)) => return self.error(&format!("unexpected {}", node)),
                Ok(node) => node,
                Err(e) => return Err(e),
            };
            self.tree
                .as_mut()
                .and_then(|tree| {
                    tree.root.as_mut().and_then(|r| match *r {
                        Nodes::List(ref mut r) => {
                            r.append(node);
                            Some(())
                        }
                        _ => None,
                    })
                })
                .ok_or_else(|| self.error_msg("invalid root node"))?;

            t = match self.next() {
                None => return self.error(&format!("unable to peek for tree {}", id)),
                Some(t) => t,
            };
        }
        self.backup(t);
        if let Some(root) = self.tree.as_mut().and_then(|tree| tree.root.take()) {
            let root = match root {
                Nodes::List(list) => Nodes::List(finish_list(list)),
                other => other,
            };
            if let Some(tree) = self.tree.as_mut() {
                tree.root = Some(root);
            }
        }
        Ok(())
    }

    fn parse_definition(&mut self) -> Result<(), ParseError> {
        let context = "define clause";
        let id = self.tree_id;
        let token = self.next_non_space_must(context)?;
        let name = self.parse_template_name(&token, context)?;
        self.expect(&ItemType::ItemRightDelim, "define end")?;
        self.start_parse(name, id + 1);
        let (list, end) = self.item_list()?;
        if *end.typ() != NodeType::End {
            return Err(self.unexpected(&end, context));
        }
        if let Some(tree) = self.tree.as_mut() {
            tree.root = Some(Nodes::List(list));
        }
        self.stop_parse()
    }

    fn item_list(&mut self) -> Result<(ListNode, Nodes), ParseError> {
        // Every nested body is charged here; parentheses and `else if` are charged
        // where they recurse.
        self.nested(BODY_COST, Self::item_list_body)
    }

    /// Runs one recursive step of the parser, refusing it once the budget is spent.
    /// Every way the parser re-enters itself has to go through here, or a short
    /// template can overflow the stack.
    fn nested<T>(
        &mut self,
        cost: usize,
        step: impl FnOnce(&mut Self) -> Result<T, ParseError>,
    ) -> Result<T, ParseError> {
        if self.nesting_spent + cost > NESTING_BUDGET {
            return Err(ParseError::MaxParseDepth(MAX_PARSE_DEPTH));
        }
        self.nesting_spent += cost;
        let result = step(self);
        self.nesting_spent -= cost;
        result
    }

    fn item_list_body(&mut self) -> Result<(ListNode, Nodes), ParseError> {
        let peeked = self.peek_non_space_must("item list")?;
        let pos = peeked.pos;
        let line = peeked.line;
        let col = peeked.col;
        let len = peeked.val.len();
        let mut list = ListNode::new(pos, line, col, len);
        while self.peek_non_space_must("item list")?.typ != ItemType::ItemEOF {
            let node = self.text_or_action()?;
            match *node.typ() {
                NodeType::End | NodeType::Else => {
                    return Ok((finish_list(list), node));
                }
                _ => list.append(node),
            }
        }
        self.error("unexpected EOF")
    }

    fn text_or_action(&mut self) -> Result<Nodes, ParseError> {
        match self.next_non_space() {
            Some(ref item) if item.typ == ItemType::ItemText => Ok(Nodes::Text(TextNode::new(
                item.pos,
                item.line,
                item.col,
                item.val.len(),
                item.val.clone(),
            ))),
            Some(ref item) if item.typ == ItemType::ItemLeftDelim => self.action(),
            Some(ref item) => Err(self.unexpected(item, "input")),
            _ => self.error("unexpected end of input"),
        }
    }

    fn action(&mut self) -> Result<Nodes, ParseError> {
        let token = self.next_non_space_must("action")?;
        match token.typ {
            ItemType::ItemBlock => return self.block_control(),
            ItemType::ItemBreak => return self.loop_control(&token),
            ItemType::ItemContinue => return self.loop_control(&token),
            ItemType::ItemElse => return self.else_control(),
            ItemType::ItemEnd => return self.end_control(),
            ItemType::ItemIf => return self.if_control(),
            ItemType::ItemRange => return self.range_control(),
            ItemType::ItemTemplate => return self.template_control(),
            ItemType::ItemWith => return self.with_control(),
            _ => {}
        }
        let pos = token.pos;
        let line = token.line;
        let col = token.col;
        self.backup(token);
        let pipe = self.pipeline("command")?;
        // `pipeline` consumes the token just backed up, so it starts where the action
        // does and the action's span is exactly the pipeline's.
        debug_assert_eq!(
            pipe.pos(),
            pos,
            "action and pipeline start at the same token"
        );
        let len = pipe.len();
        Ok(Nodes::Action(Box::new(ActionNode::new(
            pos, line, col, len, pipe,
        ))))
    }

    fn parse_control(
        &mut self,
        context: &str,
    ) -> Result<(NodeSpan, PipeNode, ListNode, Option<ListNode>, Pos), ParseError> {
        let vars_len = self
            .tree
            .as_ref()
            .map(|t| t.vars.len())
            .ok_or(ParseError::NoTree)?;
        let pipe = self.pipeline(context)?;
        // A control takes its span from its pipeline, so an error in the pipeline is
        // reported against the expression that failed rather than the keyword.
        let span = NodeSpan::at(
            self.tree_id,
            pipe.pos(),
            pipe.line(),
            pipe.col(),
            pipe.len(),
        );
        // Go counts the body only, so a `{{break}}` in a `{{range}}`'s own `{{else}}`
        // is refused: that branch runs when there was nothing to iterate.
        //
        // The depth is put back by restoring what it was, not by decrementing. A
        // `{{block}}` in the body parses as its own template and sets the depth to
        // zero; if that body then fails -- which is exactly what a `{{break}}` inside
        // it does -- it never restores, and a decrement here underflowed and panicked.
        let outer_range_depth = self.range_depth;
        if context == "range" {
            self.range_depth += 1;
        }
        let body = self.item_list();
        self.range_depth = outer_range_depth;
        let (list, next) = body?;
        // Where this construct's text stops: just past the `{{end}}` that closed it.
        let mut body_end = next.extent();
        let else_list = match *next.typ() {
            NodeType::End => None,
            NodeType::Else => {
                // `else if` belongs to `if`, `else with` to `with`.
                let chained = match context {
                    "if" => Some((ItemType::ItemIf, Self::if_control as fn(&mut Self) -> _)),
                    "with" => Some((ItemType::ItemWith, Self::with_control as fn(&mut Self) -> _)),
                    _ => None,
                };
                let chained = match chained {
                    Some((keyword, control)) if self.peek_must("else")?.typ == keyword => {
                        Some(control)
                    }
                    _ => None,
                };
                if let Some(control) = chained {
                    self.next_must("else")?;
                    let mut else_list =
                        ListNode::new(next.pos(), next.line(), next.col(), next.len());
                    else_list.append(self.nested(ELSE_IF_COST, control)?);
                    let else_list = finish_list(else_list);
                    // `else if` shares the enclosing `{{end}}`, which the nested `if`
                    // consumed, so the body runs to wherever that one ended.
                    body_end = else_list.pos() + else_list.len();
                    Some(else_list)
                } else {
                    let (else_list, next) = self.item_list()?;
                    if *next.typ() != NodeType::End {
                        return self.error(&format!("expected end; found {}", next));
                    }
                    body_end = next.extent();
                    Some(else_list)
                }
            }
            _ => return self.error(&format!("expected end; found {}", next)),
        };
        if let Some(t) = self.tree.as_mut() {
            t.pop_vars(vars_len);
        }
        Ok((span, pipe, list, else_list, body_end))
    }

    fn if_control(&mut self) -> Result<Nodes, ParseError> {
        let (span, pipe, list, else_list, body_end) = self.parse_control("if")?;
        Ok(Nodes::If(Box::new(IfNode::new_if(
            span, pipe, list, else_list, body_end,
        ))))
    }

    fn range_control(&mut self) -> Result<Nodes, ParseError> {
        let (span, pipe, list, else_list, body_end) = self.parse_control("range")?;
        Ok(Nodes::Range(Box::new(RangeNode::new_range(
            span, pipe, list, else_list, body_end,
        ))))
    }

    fn with_control(&mut self) -> Result<Nodes, ParseError> {
        let (span, pipe, list, else_list, body_end) = self.parse_control("with")?;
        Ok(Nodes::With(Box::new(WithNode::new_with(
            span, pipe, list, else_list, body_end,
        ))))
    }

    /// `{{break}}` and `{{continue}}`, which take no arguments and must stand inside a
    /// `{{range}}` body.
    fn loop_control(&mut self, keyword: &Item) -> Result<Nodes, ParseError> {
        let breaking = keyword.typ == ItemType::ItemBreak;
        let name = if breaking { "break" } else { "continue" };
        if self.range_depth == 0 {
            return self.error(&format!("{{{{{name}}}}} outside {{{{range}}}}"));
        }
        let token = self.next_non_space_must(name)?;
        if token.typ != ItemType::ItemRightDelim {
            return self.error(&format!("unexpected {:?} in {{{{{name}}}}}", token.val));
        }
        let (pos, line, col, len) = (keyword.pos, keyword.line, keyword.col, keyword.val.len());
        Ok(if breaking {
            Nodes::Break(BreakNode::new(pos, line, col, len))
        } else {
            Nodes::Continue(ContinueNode::new(pos, line, col, len))
        })
    }

    fn end_control(&mut self) -> Result<Nodes, ParseError> {
        let token = self.expect(&ItemType::ItemRightDelim, "end")?;
        Ok(Nodes::End(EndNode::new(
            token.pos,
            token.line,
            token.col,
            token.val.len(),
        )))
    }

    fn else_control(&mut self) -> Result<Nodes, ParseError> {
        let next = &self.peek_non_space_must("else")?.typ;
        if matches!(next, ItemType::ItemIf | ItemType::ItemWith) {
            let peek = self.peek_non_space_must("else")?;
            return Ok(Nodes::Else(ElseNode::new(
                peek.pos,
                peek.line,
                peek.col,
                peek.val.len(),
            )));
        }
        let token = self.expect(&ItemType::ItemRightDelim, "else")?;
        Ok(Nodes::Else(ElseNode::new(
            token.pos,
            token.line,
            token.col,
            token.val.len(),
        )))
    }

    fn block_control(&mut self) -> Result<Nodes, ParseError> {
        let context = "block clause";
        let token = self.next_non_space_must(context)?;
        let name = self.parse_template_name(&token, context)?;
        let pipe = self.pipeline(context)?;

        self.max_tree_id += 1;
        let tree_id = self.max_tree_id;
        self.start_parse(name.clone(), tree_id);
        let (root, end) = self.item_list()?;
        if let Some(tree) = self.tree.as_mut() {
            tree.root = Some(Nodes::List(root));
        }
        if end.typ() != &NodeType::End {
            return self.error(&format!("unexpected {} in {}", end, context));
        }
        self.stop_parse()?;
        Ok(Nodes::Template(Box::new(TemplateNode::new(
            token.pos,
            token.line,
            token.col,
            // Spans the data pipeline, which is where an error here comes from.
            span_from_to(token.pos, pipe.pos() + pipe.len()),
            PipeOrString::String(name),
            Some(pipe),
        ))))
    }

    fn template_control(&mut self) -> Result<Nodes, ParseError> {
        let context = "template clause";
        let token = self.next_non_space().ok_or(ParseError::UnexpectedEnd)?;
        let token_len = token.val.len();
        let name = if let ItemType::ItemLeftParen = token.typ {
            #[cfg(feature = "gtmpl_dynamic_template")]
            {
                let pipe = self.nested(PAREN_COST, |p| p.pipeline(context))?;
                let close = self.next_must("template name pipeline end")?;
                // Anchor the name on its parentheses, the way a parenthesised term is
                // anchored elsewhere, so a span taken from it covers what was written.
                let end = close.pos + close.val.len();
                let span = NodeSpan::at(
                    self.tree_id,
                    token.pos,
                    token.line,
                    token.col,
                    span_from_to(token.pos, end),
                );
                PipeOrString::Pipe(pipe.reanchor(span))
            }
            #[cfg(not(feature = "gtmpl_dynamic_template"))]
            return Err(ParseError::NoDynamicTemplate);
        } else {
            PipeOrString::String(self.parse_template_name(&token, context)?)
        };
        let next = self.next_non_space().ok_or(ParseError::UnexpectedEnd)?;
        let pipe = if next.typ != ItemType::ItemRightDelim {
            self.backup(next);
            Some(self.pipeline(context)?)
        } else {
            None
        };
        // An error inside the data pipeline is reported against this node, so the
        // span has to cover the pipeline and not just the template name.
        let len = match (pipe.as_ref(), &name) {
            (Some(pipe), _) => span_from_to(token.pos, pipe.pos() + pipe.len()),
            // A parenthesised name is an expression in its own right, and without a
            // data pipe it is the only thing the span could point at.
            #[cfg(feature = "gtmpl_dynamic_template")]
            (None, PipeOrString::Pipe(name_pipe)) => {
                span_from_to(token.pos, name_pipe.pos() + name_pipe.len())
            }
            (None, _) => token_len,
        };
        Ok(Nodes::Template(Box::new(TemplateNode::new(
            token.pos, token.line, token.col, len, name, pipe,
        ))))
    }

    fn pipeline(&mut self, context: &str) -> Result<PipeNode, ParseError> {
        let mut decl = vec![];
        let mut is_assign = false;
        let mut token = self.next_non_space_must("pipeline")?;
        let pos = token.pos;
        let line = token.line;
        let col = token.col;
        let len = token.val.len();
        // The declaration and assignment forms this parses are pinned end to end in
        // tests/go_conformance.txt against real Go: `:=`, `=` without a declaration,
        // reassignment from inside a range body, two-variable range declarations,
        // and the too-many-declarations refusal.
        if token.typ == ItemType::ItemVariable {
            while token.typ == ItemType::ItemVariable {
                let token_after_var = self.next_must("variable")?;
                let next = if token_after_var.typ == ItemType::ItemSpace {
                    let next = self.next_non_space_must("variable")?;
                    if next.typ != ItemType::ItemColonEquals
                        && next.typ != ItemType::ItemAssign
                        && !(next.typ == ItemType::ItemChar && next.val == ",")
                    {
                        self.backup3(token, token_after_var, next);
                        break;
                    }
                    next
                } else {
                    token_after_var
                };
                if next.typ == ItemType::ItemColonEquals
                    || next.typ == ItemType::ItemAssign
                    || (next.typ == ItemType::ItemChar && next.val == ",")
                {
                    let variable = VariableNode::new(
                        token.pos,
                        token.line,
                        token.col,
                        token.val.len(),
                        &token.val,
                    );
                    is_assign = next.typ == ItemType::ItemAssign;
                    self.add_var(token.val.clone())?;
                    decl.push(variable);
                    if next.typ == ItemType::ItemChar && next.val == "," {
                        if context == "range" && decl.len() < 2 {
                            token = self.next_non_space_must("variable")?;
                            // Go: "range can only initialize variables".
                            match token.typ {
                                ItemType::ItemVariable => continue,
                                // `{{range $a, }}` is left to the pipeline check.
                                ItemType::ItemRightDelim | ItemType::ItemRightParen => {
                                    self.backup(token);
                                }
                                _ => return self.error("range can only initialize variables"),
                            }
                        }
                        return self.error(&format!("too many declarations in {}", context));
                    }
                } else {
                    self.backup2(token, next);
                }
                break;
            }
        } else {
            self.backup(token);
        }
        let mut pipe = PipeNode::new(pos, line, col, len, decl);
        pipe.is_assign = is_assign;
        let mut token = self.next_non_space_must("pipeline")?;
        loop {
            match token.typ {
                ItemType::ItemRightDelim | ItemType::ItemRightParen => {
                    self.check_pipeline(&mut pipe, context)?;
                    pipe.cmds.shrink_to_fit();
                    pipe.decl.shrink_to_fit();
                    // Span to the end of the last command, so the delimiter and any
                    // trailing space stay out of it. `check_pipeline` has already
                    // rejected an empty pipeline.
                    if let Some(last) = pipe.cmds.last() {
                        let end = last.pos() + last.len();
                        pipe = pipe.finish(end);
                    }
                    if token.typ == ItemType::ItemRightParen {
                        self.backup(token);
                    }
                    return Ok(pipe);
                }
                ItemType::ItemBool
                | ItemType::ItemCharConstant
                | ItemType::ItemDot
                | ItemType::ItemField
                | ItemType::ItemIdentifier
                | ItemType::ItemNumber
                | ItemType::ItemNil
                | ItemType::ItemRawString
                | ItemType::ItemString
                | ItemType::ItemVariable
                | ItemType::ItemLeftParen => {
                    self.backup(token);
                    pipe.append(self.command()?);
                }
                _ => return Err(self.unexpected(&token, context)),
            }
            token = self.next_non_space_must("pipeline")?;
        }
    }

    fn check_pipeline(&mut self, pipe: &mut PipeNode, context: &str) -> Result<(), ParseError> {
        if pipe.cmds.is_empty() {
            return self.error(&format!("missing value for {}", context));
        }
        for (i, c) in pipe.cmds.iter().enumerate().skip(1) {
            match c.args.first() {
                Some(n) => match *n.typ() {
                    NodeType::Bool
                    | NodeType::Dot
                    | NodeType::Nil
                    | NodeType::Number
                    | NodeType::String => {
                        return self.error(&format!(
                            "non executable command in pipeline stage {}",
                            i + 2
                        ))
                    }
                    _ => {}
                },
                None => {
                    return self.error(&format!(
                        "non executable command in pipeline stage {}",
                        i + 2
                    ))
                }
            }
        }
        Ok(())
    }

    fn command(&mut self) -> Result<CommandNode, ParseError> {
        let peeked = self.peek_non_space_must("command")?;
        let pos = peeked.pos;
        let line = peeked.line;
        let col = peeked.col;
        let len = peeked.val.len();
        let mut cmd = CommandNode::new(pos, line, col, len);
        loop {
            self.peek_non_space_must("operand")?;
            if let Some(operand) = self.operand()? {
                cmd.append(operand);
            }
            let token = self.next_must("command")?;
            match token.typ {
                ItemType::ItemSpace => continue,
                ItemType::ItemError => return self.error(&token.val),
                ItemType::ItemRightDelim | ItemType::ItemRightParen => self.backup(token),
                ItemType::ItemPipe => {}
                _ => return self.error(&format!("unexpected {} in operand", token)),
            };
            break;
        }
        if cmd.args.is_empty() {
            return self.error("empty command");
        }
        // Most commands have one operand, and a fresh `Vec` reserves four.
        cmd.args.shrink_to_fit();
        if let Some(last) = cmd.args.last() {
            let end = last.extent();
            cmd = cmd.finish(end);
        }
        Ok(cmd)
    }

    fn operand(&mut self) -> Result<Option<Nodes>, ParseError> {
        let node = self.term()?;
        match node {
            None => Ok(None),
            Some(n) => {
                let next = self.next_must("operand")?;
                if next.typ == ItemType::ItemField {
                    let typ = n.typ().clone();
                    match typ {
                        NodeType::Bool
                        | NodeType::String
                        | NodeType::Number
                        | NodeType::Nil
                        | NodeType::Dot => {
                            return self.error(&format!("unexpected . after term {}", n));
                        }
                        _ => {}
                    };
                    // The chain expression starts at its base term, not at the first
                    // dot, so the node is anchored there -- otherwise `pos` would
                    // point into the middle of the expression while `len` measured
                    // from its start, and the two would describe different spans.
                    let base_pos = n.pos();
                    let base_line = n.line();
                    let base_col = n.col();
                    let mut chain =
                        ChainNode::new(base_pos, base_line, base_col, next.val.len(), n);
                    // Track the end of the last field token. The span cannot be taken
                    // from `to_string()`: a node does not re-render to the source it was
                    // parsed from, and `FieldNode` in particular drops the leading dot.
                    let mut chain_end = next.pos + next.val.len();
                    chain.add(&next.val);
                    while self
                        .peek()
                        .map(|p| p.typ == ItemType::ItemField)
                        .unwrap_or(false)
                    {
                        let field = self.next().unwrap();
                        chain_end = field.pos + field.val.len();
                        chain.add(&field.val);
                    }
                    let chain = chain.finish(chain_end);
                    let chain_len = chain.len();
                    let n = match typ {
                        // Rendered only for these two: doing it for a `Chain` as
                        // well would re-render the whole nest at every level of it.
                        NodeType::Field => Nodes::Field(FieldNode::new(
                            base_pos,
                            base_line,
                            base_col,
                            chain_len,
                            &chain.to_string(),
                        )),
                        NodeType::Variable => Nodes::Variable(VariableNode::new(
                            base_pos,
                            base_line,
                            base_col,
                            chain_len,
                            &chain.to_string(),
                        )),
                        _ => Nodes::Chain(chain),
                    };
                    Ok(Some(n))
                } else {
                    self.backup(next);
                    Ok(Some(n))
                }
            }
        }
    }

    fn term(&mut self) -> Result<Option<Nodes>, ParseError> {
        let token = self.next_non_space_must("token")?;
        let token_len = token.val.len();
        let node = match token.typ {
            ItemType::ItemError => return self.error(&token.val),
            ItemType::ItemIdentifier => {
                if !self.has_func(&token.val) {
                    return self.error(&format!("function {} not defined", token.val));
                }
                Nodes::Identifier(IdentifierNode::at(
                    NodeSpan::at(self.tree_id, token.pos, token.line, token.col, token_len),
                    token.val,
                ))
            }
            ItemType::ItemDot => {
                Nodes::Dot(DotNode::new(token.pos, token.line, token.col, token_len))
            }
            ItemType::ItemNil => {
                Nodes::Nil(NilNode::new(token.pos, token.line, token.col, token_len))
            }
            ItemType::ItemVariable => Nodes::Variable(
                self.use_var(token.pos, token.line, token.col, token_len, &token.val)?,
            ),
            ItemType::ItemField => Nodes::Field(FieldNode::new(
                token.pos, token.line, token.col, token_len, &token.val,
            )),
            ItemType::ItemBool => Nodes::Bool(BoolNode::new(
                token.pos,
                token.line,
                token.col,
                token_len,
                token.val == "true",
            )),
            ItemType::ItemCharConstant | ItemType::ItemNumber => {
                match NumberNode::new(
                    token.pos, token.line, token.col, token_len, token.val, &token.typ,
                ) {
                    Ok(n) => Nodes::Number(Box::new(n)),
                    Err(e) => return self.error(&e.to_string()),
                }
            }
            ItemType::ItemLeftParen => {
                let pipe = self.nested(PAREN_COST, |p| p.pipeline("parenthesized pipeline"))?;
                let next = self.next_must("parenthesized pipeline")?;
                if next.typ != ItemType::ItemRightParen {
                    return self.error(&format!("unclosed right paren: unexpected {}", next));
                }
                // As a term this stands for the whole parenthesised expression, so it
                // is anchored at the `(` and reaches past the `)`. Left on the inner
                // pipeline's own span, a chain built on it would start after the `(`
                // while still ending past the `)`.
                let end = next.pos + next.val.len();
                let span = NodeSpan::at(
                    self.tree_id,
                    token.pos,
                    token.line,
                    token.col,
                    span_from_to(token.pos, end),
                );
                Nodes::Pipe(pipe.reanchor(span))
            }
            ItemType::ItemString | ItemType::ItemRawString => {
                if let Some(s) = unquote_str(&token.val) {
                    Nodes::String(Box::new(StringNode::new(
                        token.pos, token.line, token.col, token_len, token.val, s,
                    )))
                } else {
                    return self.error(&format!("unable to unqote string: {}", token.val));
                }
            }

            _ => {
                self.backup(token);
                return Ok(None);
            }
        };
        Ok(Some(node))
    }

    fn use_var(
        &self,
        pos: Pos,
        line: usize,
        col: usize,
        len: usize,
        name: &str,
    ) -> Result<VariableNode, ParseError> {
        if name == "$" {
            return Ok(VariableNode::new(pos, line, col, len, name));
        }
        self.tree
            .as_ref()
            .filter(|t| t.declared.contains_key(name))
            .map(|_| VariableNode::new(pos, line, col, len, name))
            .ok_or_else(|| self.error_msg(&format!("undefined variable {}", name)))
    }

    fn parse_template_name(&self, token: &Item, context: &str) -> Result<String, ParseError> {
        match token.typ {
            ItemType::ItemString | ItemType::ItemRawString => unquote_str(&token.val)
                .ok_or_else(|| ParseError::UnableToParseString(token.val.clone())),
            _ => Err(self.unexpected(token, context)),
        }
    }
}

impl Iterator for Parser {
    type Item = Item;
    fn next(&mut self) -> Option<Item> {
        let item = if self.peek_count > 0 {
            self.peek_count -= 1;
            self.token.pop_front()
        } else {
            self.next_from_lex()
        };
        match item {
            Some(item) => {
                self.line = item.line;
                self.col = item.col;
                self.len = item.val.len();
                Some(item)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests_mocked {
    use super::*;
    use crate::lexer::ItemType;
    use gtmpl_value_ng::Value;

    /*
       ItemText
       ItemLeftDelim
       ItemSpace
       ItemIf
       ItemSpace
       ItemIdentifier
       ItemSpace
       ItemString
       ItemSpace
       ItemString
       ItemSpace
       ItemRightDelim
       ItemEOF
    */

    fn make_parser() -> Parser {
        let s = r#"something {{ if eq "foo" "bar" }}"#;
        make_parser_with(s)
    }

    fn make_parser_with(s: &str) -> Parser {
        make_parser_with_funcs(s, &[])
    }

    fn make_parser_with_funcs(s: &str, funcs: &[&str]) -> Parser {
        let lex = Lexer::new(s.to_owned());
        Parser {
            name: String::from("foo"),
            funcs: funcs.iter().map(|&k| k.to_owned()).collect(),
            lex: Some(lex),
            line: 0,
            col: 0,
            len: 0,
            token: VecDeque::new(),
            peek_count: 0,
            tree_set: HashMap::new(),
            tree_id: 0,
            tree: None,
            tree_stack: VecDeque::new(),
            max_tree_id: 0,
            nesting_spent: 0,
            range_depth: 0,
            enclosing_range_depth: Vec::new(),
        }
    }

    #[test]
    fn test_iter() {
        let mut p = make_parser();
        assert_eq!(p.next().map(|n| n.typ), Some(ItemType::ItemText));
        assert_eq!(p.count(), 12);
    }

    #[test]
    fn test_backup() {
        let mut t = make_parser();
        assert_eq!(t.next().map(|n| n.typ), Some(ItemType::ItemText));
        let i = t.next().unwrap();
        let s = i.to_string();
        t.backup(i);
        assert_eq!(t.next().map(|n| n.to_string()), Some(s));
        assert_eq!(t.last().map(|n| n.typ), Some(ItemType::ItemEOF));
    }
    #[test]
    fn test_backup3() {
        let mut t = make_parser();
        assert_eq!(t.next().map(|n| n.typ), Some(ItemType::ItemText));
        let t0 = t.next().unwrap();
        let t1 = t.next().unwrap();
        let t2 = t.next().unwrap();
        assert_eq!(t0.typ, ItemType::ItemLeftDelim);
        assert_eq!(t1.typ, ItemType::ItemSpace);
        assert_eq!(t2.typ, ItemType::ItemIf);
        t.backup3(t0, t1, t2);
        let t0 = t.next().unwrap();
        let t1 = t.next().unwrap();
        let t2 = t.next().unwrap();
        assert_eq!(t0.typ, ItemType::ItemLeftDelim);
        assert_eq!(t1.typ, ItemType::ItemSpace);
        assert_eq!(t2.typ, ItemType::ItemIf);
        assert_eq!(t.last().map(|n| n.typ), Some(ItemType::ItemEOF));
    }

    #[test]
    fn test_next_non_space() {
        let mut t = make_parser();
        t.next();
        let i = t.next().unwrap();
        let typ = i.typ;
        assert_eq!(typ, ItemType::ItemLeftDelim);
        assert_eq!(t.next_non_space().map(|n| n.typ), Some(ItemType::ItemIf));
        assert_eq!(t.last().map(|n| n.typ), Some(ItemType::ItemEOF));
    }

    #[test]
    fn test_peek_non_space() {
        let mut t = make_parser();
        t.next();
        let i = t.next().unwrap();
        let typ = i.typ;
        assert_eq!(typ, ItemType::ItemLeftDelim);
        assert_eq!(
            t.peek_non_space_must("").map(|n| &n.typ).unwrap(),
            &ItemType::ItemIf
        );
        assert_eq!(t.next().map(|n| n.typ), Some(ItemType::ItemIf));
        assert_eq!(t.last().map(|n| n.typ), Some(ItemType::ItemEOF));
    }

    #[test]
    fn test_display() {
        let raw = r#"{{if .}}2000{{else}} 3000 {{end}}"#;
        let mut ts = parse(String::default(), String::from(raw), HashSet::default()).unwrap();
        let tree = ts.get_mut("").unwrap();
        if let Some(ref root) = tree.root {
            assert_eq!(raw, format!("{}", root))
        } else {
            panic!()
        }
    }

    #[test]
    fn parse_basic_tree() {
        let mut p = make_parser_with(r#"{{ if eq .foo "bar" }} 2000 {{ end }}"#);
        let r = p.parse_tree();
        assert_eq!(
            r.err().unwrap().to_string(),
            "template: foo:1:7:2:function eq not defined"
        );
        let funcs = &["eq"];
        let mut p = make_parser_with_funcs(r#"{{ if eq .foo "bar" }} 2000 {{ end }}"#, funcs);
        let r = p.parse_tree();
        assert!(r.is_ok());
        let funcs = &["eq"];
        let mut p = make_parser_with_funcs(r#"{{ if eq 1 2 }} 2000 {{ end }}"#, funcs);
        let r = p.parse_tree();
        assert!(r.is_ok());
    }

    #[test]
    fn test_pipeline_simple() {
        let mut p = make_parser_with(r#" $foo, $bar := yay | blub "2000" }}"#);
        let pipe = p.pipeline("range");
        // broken for now
        assert!(pipe.is_err());
    }

    #[test]
    fn test_assign_string() {
        let mut p = make_parser_with(r#"{{ with $bar := "foo" }}{{ $bar }}{{ end }}"#);
        let r = p.parse_tree();
        assert!(r.is_ok());
    }

    #[test]
    fn test_term() {
        let mut p = make_parser_with(r#"{{true}}"#);
        p.next();
        let t = p.term();
        // broken for now
        assert!(t.is_ok());
        let t = t.unwrap();
        assert!(t.is_some());
        let t = t.unwrap();
        assert_eq!(t.typ(), &NodeType::Bool);
        if let Nodes::Bool(n) = t {
            assert_eq!(n.value, Value::from(true));
        } else {
            panic!()
        }

        let mut p = make_parser_with(r#"{{ false }}"#);
        p.next();
        let t = p.term();
        // broken for now
        assert!(t.is_ok());
        let t = t.unwrap();
        assert!(t.is_some());
        let t = t.unwrap();
        assert_eq!(t.typ(), &NodeType::Bool);
        assert_eq!(t.typ(), &NodeType::Bool);
        if let Nodes::Bool(n) = t {
            assert_eq!(n.value, Value::from(false));
        } else {
            panic!()
        }
    }
}

#[cfg(test)]
mod span_tests {
    use super::*;

    fn root_span(source: &str) -> (Pos, usize) {
        let trees = parse("t".to_owned(), source.to_owned(), HashSet::new())
            .unwrap_or_else(|e| panic!("{:?} should parse: {}", source, e));
        let root = trees["t"]
            .root
            .as_ref()
            .unwrap_or_else(|| panic!("{:?} has no root", source));
        (root.pos(), root.len())
    }

    /// A list's extent used to stop at its last child's reported span, which for a
    /// branch is only its pipeline -- so the root list of `{{if .cond}}x{{end}}`
    /// claimed to be ten bytes of a twenty-byte template.
    #[test]
    fn a_list_spans_through_its_last_branchs_end() {
        for source in [
            "{{if .cond}}x{{end}}",
            "{{range .items}}x{{end}}",
            "{{with .thing}}x{{end}}",
            "{{if .a}}x{{else}}y{{end}}",
            "{{if .a}}x{{else if .b}}y{{end}}",
            "{{if .a}}x{{else if .b}}y{{else}}z{{end}}",
            "{{if .a}}{{if .b}}x{{end}}{{end}}",
            "text {{if .a}}x{{end}}",
        ] {
            let (pos, len) = root_span(source);
            assert_eq!(pos, 0, "{:?} starts at zero", source);
            assert_eq!(
                pos + len,
                source.len(),
                "{:?} should span all {} bytes, got {}",
                source,
                source.len(),
                len
            );
        }
    }

    /// The invariant itself: a list ends where its last child ends. That is not
    /// always the end of the source -- an action's span is its pipeline, so the
    /// trailing ` }}` stays outside it, which is deliberate and unchanged.
    #[test]
    fn a_list_ends_where_its_last_child_ends() {
        for source in [
            "{{if .a}}x{{end}} tail",
            "{{ .a }}",
            "plain text",
            "{{ .a }} and {{ .b }}",
            "{{if .a}}x{{end}}{{ .b }}",
        ] {
            let trees = parse("t".to_owned(), source.to_owned(), HashSet::new()).unwrap();
            let root = trees["t"].root.as_ref().unwrap();
            let Nodes::List(ref list) = *root else {
                panic!("the root of {:?} is not a list", source)
            };
            let last = list
                .nodes
                .last()
                .expect("a non-empty template has children");
            assert_eq!(
                root.pos() + root.len(),
                last.extent(),
                "{:?} should end where its last child does",
                source
            );
        }
    }

    /// Text after the branch does carry the list to the end of the source.
    #[test]
    fn a_trailing_text_node_carries_the_list_to_the_end() {
        for source in ["{{if .a}}x{{end}} tail", "plain text", "{{ .a }} tail"] {
            let (pos, len) = root_span(source);
            assert_eq!(pos + len, source.len(), "{:?}", source);
        }
    }
}
