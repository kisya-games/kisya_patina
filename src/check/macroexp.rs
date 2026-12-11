use crate::{
    ast::{Kind, ListKind, Node, TableKey, TokenKind},
    types::Where,
};

/// Tree of a call to the macroexp `macroexp` with the argument expressions
/// `args`, every copied node moved to the call at `w`, like
/// `expand_macroexp`.
pub fn expand(w: Where, args: &[Node], macroexp: &Node) -> Option<Node> {
    let Kind::Macroexp(def) = &macroexp.kind else { return None };
    let argnames: Vec<&str> = match &def.args.kind {
        Kind::List(_, items) => items
            .iter()
            .map(|a| match &a.kind {
                Kind::Argument { name, .. } => name.as_str(),
                _ => "",
            })
            .collect(),
        _ => Vec::new(),
    };
    Some(copy(&def.exp, w, args, &argnames))
}

/// Moves a copied node to the call, like the end of `on_node`.
fn relocate(mut node: Node, w: Where) -> Node {
    node.yend = w.y + (node.yend - node.y);
    node.y = w.y;
    node.x = w.x;
    node
}

fn copy(node: &Node, w: Where, args: &[Node], argnames: &[&str]) -> Node {
    crate::stack::grow(|| {
        if let Kind::Token(TokenKind::Variable | TokenKind::Varargs, tk) = &node.kind
            && let Some(i) = argnames.iter().position(|a| a == tk)
        {
            let arg = if tk == "..." {
                let rest = args.get(i..).map(<[Node]>::to_vec).unwrap_or_default();
                Node::new(w, Kind::List(ListKind::Expressions, rest))
            } else {
                match args.get(i) {
                    Some(a) => a.clone(),
                    None => Node::new(w, Kind::Token(TokenKind::Nil, "nil".into())),
                }
            };
            return relocate(arg, w);
        }
        let mut out = node.clone();
        let rec = |n: &mut Box<Node>| **n = copy(n, w, args, argnames);
        match &mut out.kind {
            Kind::List(_, items)
            | Kind::LiteralTable(items)
            | Kind::Statements(items)
            | Kind::If(items) => {
                for item in items.iter_mut() {
                    *item = copy(item, w, args, argnames);
                }
            },
            Kind::Paren(e) => rec(e),
            Kind::Op { op, e1, e2 } => {
                rec(e1);
                if let Some(e2) = e2
                    && !matches!(op.op, "is" | "as")
                {
                    rec(e2);
                }
            },
            Kind::LiteralTableItem { key, value, .. } => {
                if let TableKey::Long(k) = key {
                    rec(k);
                }
                rec(value);
            },
            Kind::Function(def) => {
                rec(&mut def.args);
                rec(&mut def.body);
            },
            _ => {},
        }
        relocate(out, w)
    })
}
