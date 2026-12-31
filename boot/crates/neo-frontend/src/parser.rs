use crate::lexer::{Tok, Token};
use crate::surface::*;
use neo_common::error::{Error, Result, Span};

pub struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    /// True while parsing a type: `T[...]` there is implicit application, not
    /// a vector subscript.
    in_type: bool,
    /// False while parsing a match scrutinee, where `{` opens the arms.
    record_literals: bool,
}

pub fn parse_source(src: &str) -> Result<Program> {
    parse_source_in_file(src, 0)
}

pub fn parse_source_in_file(src: &str, file: u32) -> Result<Program> {
    let tokens = crate::lexer::lex_in_file(src, file)?;
    let mut p = Parser::new(tokens);
    p.parse_program()
}

pub fn parse_expr_source(src: &str) -> Result<Expr> {
    let tokens = crate::lexer::lex(src)?;
    let mut p = Parser::new(tokens);
    p.skip_newlines();
    let e = p.parse_expr()?;
    p.skip_newlines();
    if !p.at(&Tok::Eof) {
        return Err(Error::at(
            p.peek().span,
            "unexpected token after expression",
        ));
    }
    Ok(e)
}

impl Parser {
    pub fn new(tokens: Vec<Token>) -> Self {
        Self {
            tokens,
            pos: 0,
            in_type: false,
            record_literals: true,
        }
    }

    pub fn parse_program(&mut self) -> Result<Program> {
        let items = self.parse_items_until_end()?;
        Ok(Program {
            items,
            files: Vec::new(),
        })
    }

    fn parse_items_until_end(&mut self) -> Result<Vec<Item>> {
        let mut items = Vec::new();
        loop {
            self.skip_newlines();
            if self.at(&Tok::Eof) {
                return Ok(items);
            }
            if self.at(&Tok::Hash) {
                let keep = self.parse_attributes()?;
                let item = self.parse_item()?;
                if keep {
                    items.push(item);
                }
                continue;
            }
            items.push(self.parse_item()?);
        }
    }

    fn parse_items_until_brace(&mut self, open: neo_common::error::Span) -> Result<Vec<Item>> {
        let mut items = Vec::new();
        loop {
            self.skip_newlines();
            if self.at(&Tok::RBrace) {
                self.advance();
                return Ok(items);
            }
            if self.at(&Tok::Eof) {
                return Err(Error::at(open, "unterminated module"));
            }
            if self.at(&Tok::Hash) {
                let keep = self.parse_attributes()?;
                let item = self.parse_item()?;
                if keep {
                    items.push(item);
                }
                continue;
            }
            items.push(self.parse_item()?);
        }
    }

    fn parse_attributes(&mut self) -> Result<bool> {
        let mut keep = false;
        while self.at(&Tok::Hash) {
            self.advance();
            self.expect(&Tok::LBracket, "expected `[` after `#`")?;
            let name = self.expect_ident("expected an attribute name")?;
            let mut flag = String::new();
            if self.at(&Tok::LParen) {
                self.advance();
                flag = self.expect_ident("expected a configuration flag")?;
                self.expect(&Tok::RParen, "expected `)` in attribute")?;
            }
            if name == "cfg" && flag == "build" {
                keep = true;
            }
            self.expect(&Tok::RBracket, "expected `]` after attribute")?;
            if self.at(&Tok::Newline) {
                self.skip_newlines();
            }
        }
        Ok(keep)
    }

    fn parse_item(&mut self) -> Result<Item> {
        let is_pub = if self.at(&Tok::Pub) {
            self.advance();
            true
        } else {
            false
        };
        match self.peek().tok.clone() {
            Tok::Mod => Ok(Item::Mod(self.parse_mod(is_pub)?)),
            Tok::Use => Ok(Item::Use(self.parse_use(is_pub)?)),
            Tok::Enum => Ok(Item::Enum(self.parse_enum(is_pub)?)),
            Tok::Struct => Ok(Item::Enum(self.parse_struct(is_pub)?)),
            Tok::TypeAlias => Ok(Item::TypeAlias(self.parse_type_alias(is_pub)?)),
            Tok::Extern => Ok(Item::Extern(self.parse_extern(is_pub)?)),
            Tok::Fn => Ok(Item::Fn(self.parse_fn(is_pub)?)),
            Tok::Impl if !is_pub => Ok(Item::Impl(self.parse_impl()?)),
            Tok::Impl => Err(Error::at(
                self.peek().span,
                "`impl` blocks cannot be `pub`; declare individual methods `pub`",
            )),
            Tok::Trait => Ok(Item::Trait(self.parse_trait(is_pub)?)),
            _ => Err(Error::at(
                self.peek().span,
                "expected `mod`, `use`, `enum`, `extern fn`, `fn`, or `impl`",
            )),
        }
    }

    fn parse_mod(&mut self, is_pub: bool) -> Result<ModDecl> {
        let span = self.peek().span;
        self.expect(&Tok::Mod, "expected `mod`")?;
        let name = self.expect_ident("expected a module name")?;
        if self.at(&Tok::Semicolon) {
            self.advance();
            return Ok(ModDecl {
                name,
                is_pub,
                items: None,
                span,
            });
        }
        if !self.at(&Tok::LBrace) {
            return Err(Error::at(
                self.peek().span,
                "expected `{` or `;` after a module name",
            ));
        }
        self.advance();
        let items = self.parse_items_until_brace(span)?;
        Ok(ModDecl {
            name,
            is_pub,
            items: Some(items),
            span,
        })
    }

    fn parse_use(&mut self, is_pub: bool) -> Result<UseDecl> {
        let span = self.peek().span;
        self.expect(&Tok::Use, "expected `use`")?;
        let tree = self.parse_use_tree()?;
        if !self.at(&Tok::Newline) && !self.at(&Tok::Eof) && !self.at(&Tok::RBrace) {
            return Err(Error::at(
                self.peek().span,
                "expected a newline after `use`",
            ));
        }
        Ok(UseDecl { is_pub, tree, span })
    }

    fn parse_use_tree(&mut self) -> Result<UseTree> {
        let span = self.peek().span;
        let mut segments = vec![self.expect_ident("expected a name in `use`")?];
        loop {
            if !self.at(&Tok::ColonColon) {
                break;
            }
            self.advance();
            if self.at(&Tok::Star) {
                self.advance();
                return Ok(UseTree::Glob { segments, span });
            }
            if self.at(&Tok::LBrace) {
                self.advance();
                let mut items = Vec::new();
                self.skip_newlines();
                if !self.at(&Tok::RBrace) {
                    loop {
                        items.push(self.parse_use_tree()?);
                        if self.at(&Tok::Newline) {
                            self.skip_newlines();
                            if self.at(&Tok::RBrace) {
                                self.advance();
                                break;
                            }
                            continue;
                        }
                        if self.at(&Tok::Comma) {
                            return Err(Error::at(
                                self.peek().span,
                                "commas are not allowed in a `use` group; use newlines",
                            ));
                        }
                        self.expect(&Tok::RBrace, "expected `}` in a `use` group")?;
                        break;
                    }
                } else {
                    self.advance();
                }
                return Ok(UseTree::Group {
                    prefix: segments,
                    items,
                    span,
                });
            }
            segments.push(self.expect_ident("expected a name after `::`")?);
        }
        let alias = if self.at(&Tok::As) {
            self.advance();
            Some(self.expect_ident("expected an alias after `as`")?)
        } else {
            None
        };
        Ok(UseTree::Name {
            segments,
            alias,
            span,
        })
    }

    fn parse_enum(&mut self, is_pub: bool) -> Result<EnumDecl> {
        let span = self.peek().span;
        self.expect(&Tok::Enum, "expected `enum`")?;
        let name = self.expect_ident("expected enum name")?;
        let params = if self.at(&Tok::LBracket) {
            self.parse_params(Tok::LBracket, Tok::RBracket, true)?
        } else {
            Vec::new()
        };
        if self.at(&Tok::LParen) {
            return Err(Error::at(
                self.peek().span,
                "enum parameters must be written in `[]`, not `()`",
            ));
        }
        let sort = if self.at(&Tok::Colon) {
            self.advance();
            self.skip_newlines();
            Some(self.parse_type_expr()?)
        } else {
            None
        };
        self.skip_newlines();
        self.expect(&Tok::LBrace, "expected `{` after enum header")?;
        let mut ctors = Vec::new();
        loop {
            self.skip_newlines();
            if self.at(&Tok::RBrace) {
                self.advance();
                break;
            }
            if self.at(&Tok::Eof) {
                return Err(Error::at(span, "unterminated enum declaration"));
            }
            ctors.push(self.parse_ctor()?);
        }
        Ok(EnumDecl {
            name,
            is_pub,
            params,
            sort,
            ctors,
            form: AggregateForm::Enum,
            span,
        })
    }

    fn parse_type_alias(&mut self, is_pub: bool) -> Result<TypeAliasDecl> {
        let span = self.peek().span;
        self.expect(&Tok::TypeAlias, "expected `type`")?;
        let name = self.expect_ident("expected a type alias name")?;
        let params = if self.at(&Tok::LBracket) {
            self.parse_params(Tok::LBracket, Tok::RBracket, true)?
        } else {
            Vec::new()
        };
        self.skip_newlines();
        self.expect(&Tok::Eq, "expected `=` and a type in a type alias")?;
        self.skip_newlines();
        let ty = self.parse_type_expr()?;
        Ok(TypeAliasDecl {
            name,
            is_pub,
            params,
            ty,
            span,
        })
    }

    fn parse_struct(&mut self, is_pub: bool) -> Result<EnumDecl> {
        let span = self.peek().span;
        self.expect(&Tok::Struct, "expected `struct`")?;
        let name = self.expect_ident("expected struct name")?;
        let params = if self.at(&Tok::LBracket) {
            self.parse_params(Tok::LBracket, Tok::RBracket, true)?
        } else {
            Vec::new()
        };
        let (fields, form) = if self.at(&Tok::LParen) {
            (self.parse_fields()?, AggregateForm::Tuple)
        } else if self.at(&Tok::LBrace) {
            (self.parse_record_fields()?, AggregateForm::Record)
        } else {
            return Err(Error::at(
                self.peek().span,
                "expected `(` or `{` after the struct name",
            ));
        };
        if fields.iter().any(|f| f.name.is_none()) {
            return Err(Error::at(span, "struct fields must be named"));
        }
        let mut seen = Vec::new();
        for field in &fields {
            let name = field.name.as_deref().unwrap_or_default();
            if seen.iter().any(|s: &String| s == name) {
                return Err(Error::at(
                    field.span,
                    format!("struct field `{}` is declared twice", name),
                ));
            }
            seen.push(name.to_string());
        }
        Ok(EnumDecl {
            name: name.clone(),
            is_pub,
            params,
            sort: None,
            ctors: vec![CtorDecl {
                name,
                fields,
                result: None,
                span,
            }],
            form,
            span,
        })
    }

    fn parse_record_fields(&mut self) -> Result<Vec<Field>> {
        self.expect(&Tok::LBrace, "expected `{`")?;
        let mut fields = Vec::new();
        loop {
            self.skip_newlines();
            if self.at(&Tok::RBrace) {
                self.advance();
                break;
            }
            if self.at(&Tok::Eof) {
                return Err(Error::at(
                    self.peek().span,
                    "unterminated struct declaration",
                ));
            }
            let span = self.peek().span;
            let name = self.expect_ident("expected field name")?;
            self.expect(&Tok::Colon, "expected `:` after field name")?;
            self.skip_newlines();
            let ty = self.parse_type_expr()?;
            fields.push(Field {
                name: Some(name),
                ty,
                span,
            });
            if self.at(&Tok::Comma) {
                return Err(Error::at(
                    self.peek().span,
                    "commas are not allowed between struct fields; use newlines",
                ));
            }
            if self.at(&Tok::Newline) {
                continue;
            }
            self.expect(&Tok::RBrace, "expected `}` after struct fields")?;
            break;
        }
        Ok(fields)
    }

    fn parse_ctor(&mut self) -> Result<CtorDecl> {
        let span = self.peek().span;
        let name = self.expect_ident("expected constructor name")?;
        let fields = if self.at(&Tok::LParen) {
            self.parse_fields()?
        } else {
            Vec::new()
        };
        let result = if self.at(&Tok::Colon) {
            self.advance();
            self.skip_newlines();
            Some(self.parse_type_expr()?)
        } else {
            None
        };
        if !self.at(&Tok::Newline) && !self.at(&Tok::RBrace) && !self.at(&Tok::Eof) {
            return Err(Error::at(
                self.peek().span,
                "expected a newline or `}` after constructor",
            ));
        }
        Ok(CtorDecl {
            name,
            fields,
            result,
            span,
        })
    }

    fn parse_fn(&mut self, is_pub: bool) -> Result<FnDecl> {
        let span = self.peek().span;
        self.expect(&Tok::Fn, "expected `fn`")?;
        let name = self.expect_ident("expected function name")?;
        if self.at(&Tok::Dot) {
            return Err(Error::at(
                self.peek().span,
                "methods are declared inside `impl Type { ... }`, not as `fn Type.name`",
            ));
        }
        let mut params = Vec::new();
        if self.at(&Tok::LBracket) {
            params.extend(self.parse_params(Tok::LBracket, Tok::RBracket, true)?);
        }
        params.extend(self.parse_params(Tok::LParen, Tok::RParen, false)?);
        self.expect(&Tok::Colon, "expected `:` after function parameters")?;
        self.skip_newlines();
        let ret = self.parse_type_expr()?;
        self.skip_newlines();
        let body = self.parse_block()?;
        Ok(FnDecl {
            namespace: None,
            module: String::new(),
            name,
            is_pub,
            params,
            ret,
            body,
            span,
        })
    }

    fn parse_trait(&mut self, is_pub: bool) -> Result<TraitDecl> {
        let span = self.peek().span;
        self.expect(&Tok::Trait, "expected `trait`")?;
        let name = self.expect_ident("expected a trait name")?;
        // Trait method signatures have no bodies in this release. Skip to the
        // matching brace so the bootstrap stays independent of trait expansion.
        loop {
            if self.at(&Tok::Eof) {
                return Err(Error::at(span, "unterminated trait declaration"));
            }
            if self.at(&Tok::LBrace) {
                self.advance();
                break;
            }
            self.advance();
        }
        let mut depth = 1usize;
        while depth > 0 {
            if self.at(&Tok::Eof) {
                return Err(Error::at(span, "unterminated trait declaration"));
            }
            if self.at(&Tok::LBrace) {
                depth += 1;
            } else if self.at(&Tok::RBrace) {
                depth -= 1;
            }
            self.advance();
        }
        if self.at(&Tok::Semicolon) {
            self.advance();
        }
        Ok(TraitDecl { name, is_pub, span })
    }

    fn parse_impl(&mut self) -> Result<ImplDecl> {
        let span = self.peek().span;
        self.expect(&Tok::Impl, "expected `impl`")?;
        let params = if self.at(&Tok::LBracket) {
            self.parse_params(Tok::LBracket, Tok::RBracket, true)?
        } else {
            Vec::new()
        };
        let target = {
            let saved = self.in_type;
            self.in_type = true;
            let result = self.parse_app();
            self.in_type = saved;
            result?
        };
        self.skip_newlines();
        self.expect(&Tok::LBrace, "expected `{` after the impl target")?;
        let mut methods = Vec::new();
        loop {
            self.skip_newlines();
            if self.at(&Tok::RBrace) {
                self.advance();
                break;
            }
            if self.at(&Tok::Eof) {
                return Err(Error::at(span, "unterminated impl block"));
            }
            let is_pub = if self.at(&Tok::Pub) {
                self.advance();
                true
            } else {
                false
            };
            if !self.at(&Tok::Fn) {
                return Err(Error::at(
                    self.peek().span,
                    "an impl block may only contain method declarations",
                ));
            }
            methods.push(self.parse_fn(is_pub)?);
        }
        Ok(ImplDecl {
            params,
            target,
            methods,
            span,
        })
    }

    /// `extern fn write(s: String): IO[T] = "import"`.
    fn parse_extern(&mut self, is_pub: bool) -> Result<ExternDecl> {
        let span = self.peek().span;
        self.expect(&Tok::Extern, "expected `extern`")?;
        self.expect(&Tok::Fn, "expected `fn` after `extern`")?;
        let name = self.expect_ident("expected a capability name")?;
        if self.at(&Tok::Dot) {
            return Err(Error::at(
                self.peek().span,
                "place a capability in a module, such as `mod stderr { pub extern fn write(...) }`",
            ));
        }
        let mut params = Vec::new();
        if self.at(&Tok::LBracket) {
            params.extend(self.parse_params(Tok::LBracket, Tok::RBracket, true)?);
        }
        params.extend(self.parse_params(Tok::LParen, Tok::RParen, false)?);
        self.expect(&Tok::Colon, "expected `:` after extern parameters")?;
        self.skip_newlines();
        // The return type is a type, so stop before a top-level `=`. The `=`
        // token is otherwise the equality-type former.
        let ret = {
            let saved = self.in_type;
            self.in_type = true;
            let result = self.parse_cmp();
            self.in_type = saved;
            result?
        };
        self.skip_newlines();
        self.expect(&Tok::Eq, "expected `=` and an import string")?;
        self.skip_newlines();
        let import = match &self.peek().tok {
            Tok::Str(bytes) => {
                let text = std::str::from_utf8(bytes).map_err(|_| {
                    Error::at(self.peek().span, "the import string must be valid UTF-8")
                })?;
                text.to_string()
            }
            _ => {
                return Err(Error::at(
                    self.peek().span,
                    "expected an import string after `=`",
                ));
            }
        };
        self.advance();
        Ok(ExternDecl {
            module: String::new(),
            name,
            is_pub,
            params,
            ret,
            import,
            span,
        })
    }

    fn parse_params(&mut self, open: Tok, close: Tok, implicit: bool) -> Result<Vec<Param>> {
        self.expect(&open, "expected a parameter list")?;
        let mut params = Vec::new();
        if self.at(&close) {
            self.advance();
            if implicit && params.is_empty() {
                return Err(Error::at(
                    self.peek().span,
                    "an implicit parameter list cannot be empty",
                ));
            }
            return Ok(params);
        }
        loop {
            let span = self.peek().span;
            let name = self.expect_ident("expected parameter name")?;
            self.expect(&Tok::Colon, "expected `:` after parameter name")?;
            self.skip_newlines();
            let ty = self.parse_type_expr()?;
            let (mode, ty) = split_param_mode(ty);
            params.push(Param {
                name,
                ty,
                span,
                implicit,
                mode,
            });
            if self.at(&Tok::Comma) {
                self.advance();
                self.skip_newlines();
                continue;
            }
            self.expect(&close, "expected the end of the parameter list")?;
            break;
        }
        Ok(params)
    }

    fn parse_fields(&mut self) -> Result<Vec<Field>> {
        self.expect(&Tok::LParen, "expected `(`")?;
        let mut fields = Vec::new();
        if self.at(&Tok::RParen) {
            self.advance();
            return Ok(fields);
        }
        loop {
            let span = self.peek().span;
            let named =
                matches!(self.peek().tok, Tok::Ident(_)) && matches!(self.peek2().tok, Tok::Colon);
            if named {
                let name = self.expect_ident("expected field name")?;
                self.expect(&Tok::Colon, "expected `:` after field name")?;
                self.skip_newlines();
                let ty = self.parse_type_expr()?;
                fields.push(Field {
                    name: Some(name),
                    ty,
                    span,
                });
            } else {
                let ty = self.parse_type_expr()?;
                fields.push(Field {
                    name: None,
                    ty,
                    span,
                });
            }
            if self.at(&Tok::Comma) {
                self.advance();
                self.skip_newlines();
                continue;
            }
            self.expect(&Tok::RParen, "expected `)` after fields")?;
            break;
        }
        Ok(fields)
    }

    fn parse_record_literal(&mut self, name: String, span: Span) -> Result<Expr> {
        self.expect(&Tok::LBrace, "expected `{`")?;
        let mut fields = Vec::new();
        loop {
            self.skip_newlines();
            if self.at(&Tok::RBrace) {
                self.advance();
                break;
            }
            if self.at(&Tok::Eof) {
                return Err(Error::at(span, "unterminated record literal"));
            }
            let field = self.expect_ident("expected field name")?;
            self.expect(&Tok::Colon, "expected `:` after field name")?;
            self.skip_newlines();
            let value = self.parse_expr()?;
            fields.push((field, value));
            if self.at(&Tok::Comma) {
                return Err(Error::at(
                    self.peek().span,
                    "commas are not allowed between record fields; use newlines",
                ));
            }
            if self.at(&Tok::Newline) {
                continue;
            }
            self.expect(&Tok::RBrace, "expected `}` after record fields")?;
            break;
        }
        Ok(Expr::Record { name, fields, span })
    }

    fn parse_block(&mut self) -> Result<Block> {
        let span = self.peek().span;
        self.expect(&Tok::LBrace, "expected `{`")?;
        let mut stmts = Vec::new();
        loop {
            self.skip_newlines();
            if self.at(&Tok::RBrace) {
                return Err(Error::at(
                    self.peek().span,
                    "a block must end in an expression",
                ));
            }
            if self.at(&Tok::Eof) {
                return Err(Error::at(span, "unterminated block"));
            }
            if self.at(&Tok::Let) {
                let bspan = self.peek().span;
                self.advance();
                let mutable = self.at(&Tok::Mut);
                if mutable {
                    self.advance();
                }
                let name = self.expect_ident("expected a binding name after `let`")?;
                let ty = if self.at(&Tok::Colon) {
                    self.advance();
                    self.skip_newlines();
                    Some(self.parse_annotation()?)
                } else {
                    None
                };
                self.expect(&Tok::Eq, "expected `=` after the binding pattern")?;
                self.skip_newlines();
                let value = self.parse_expr()?;
                stmts.push(Stmt::Let(Binding {
                    name,
                    ty,
                    value,
                    span: bspan,
                    mutable,
                }));
                if self.at(&Tok::Newline) {
                    self.advance();
                } else if self.at(&Tok::RBrace) {
                    return Err(Error::at(
                        self.peek().span,
                        "a block must end in an expression",
                    ));
                } else {
                    return Err(Error::at(
                        self.peek().span,
                        "expected a newline after a binding",
                    ));
                }
                continue;
            }

            let tail = self.parse_expr()?;
            if self.at(&Tok::Newline) {
                self.advance();
                self.skip_newlines();
                if !self.at(&Tok::RBrace) {
                    stmts.push(Stmt::Expr(tail));
                    continue;
                }
            } else {
                self.skip_newlines();
            }
            self.expect(&Tok::RBrace, "expected `}` after block")?;
            return Ok(Block {
                stmts,
                tail: Box::new(tail),
                span,
            });
        }
    }

    fn parse_expr(&mut self) -> Result<Expr> {
        if self.at(&Tok::Fn) {
            return self.parse_fn_expr();
        }
        self.parse_equality()
    }

    /// Parse a type. Inside a type, `T[...]` is implicit application rather
    /// than a vector subscript.
    fn parse_type_expr(&mut self) -> Result<Expr> {
        let saved = self.in_type;
        self.in_type = true;
        let result = self.parse_expr();
        self.in_type = saved;
        result
    }

    /// Types in `let` annotations are parsed below `=`, so the binding
    /// separator stays unambiguous. Function and equality types therefore need
    /// parentheses in annotations.
    fn parse_annotation(&mut self) -> Result<Expr> {
        if self.at(&Tok::Fn) {
            return Err(Error::at(
                self.peek().span,
                "parenthesize a function-type annotation",
            ));
        }
        let saved = self.in_type;
        self.in_type = true;
        let result = self.parse_cmp();
        self.in_type = saved;
        result
    }

    fn parse_fn_expr(&mut self) -> Result<Expr> {
        let span = self.peek().span;
        self.expect(&Tok::Fn, "expected `fn`")?;
        let mut binders = Vec::new();
        if self.at(&Tok::LBracket) {
            binders.extend(self.parse_binders(Tok::LBracket, Tok::RBracket, true)?);
        }
        binders.extend(self.parse_binders(Tok::LParen, Tok::RParen, false)?);
        if self.at(&Tok::Arrow) {
            self.advance();
            self.skip_newlines();
            let body = self.parse_expr()?;
            Ok(Expr::FnType(binders, Box::new(body), span))
        } else if self.at(&Tok::FatArrow) {
            self.advance();
            self.skip_newlines();
            let body = self.parse_expr()?;
            Ok(Expr::FnLam(binders, Box::new(body), span))
        } else {
            Err(Error::at(
                self.peek().span,
                "expected `->` or `=>` after function binders",
            ))
        }
    }

    fn parse_binders(&mut self, open: Tok, close: Tok, implicit: bool) -> Result<Vec<Binder>> {
        self.expect(&open, "expected a binder list")?;
        let mut binders = Vec::new();
        if self.at(&close) {
            self.advance();
            if implicit {
                return Err(Error::at(
                    self.peek().span,
                    "an implicit binder list cannot be empty",
                ));
            }
            return Ok(binders);
        }
        loop {
            let bspan = self.peek().span;
            let named =
                matches!(self.peek().tok, Tok::Ident(_)) && matches!(self.peek2().tok, Tok::Colon);
            if named {
                let name = self.expect_ident("expected binder name")?;
                self.expect(&Tok::Colon, "expected `:` after binder name")?;
                self.skip_newlines();
                let ty = self.parse_type_expr()?;
                binders.push(Binder {
                    name: Some(name),
                    ty,
                    span: bspan,
                    implicit,
                });
            } else {
                let ty = self.parse_type_expr()?;
                binders.push(Binder {
                    name: None,
                    ty,
                    span: bspan,
                    implicit,
                });
            }
            if self.at(&Tok::Comma) {
                self.advance();
                self.skip_newlines();
                continue;
            }
            self.expect(&close, "expected the end of the binder list")?;
            break;
        }
        Ok(binders)
    }

    fn parse_equality(&mut self) -> Result<Expr> {
        let lhs = self.parse_cmp()?;
        if !self.at(&Tok::Eq) {
            return Ok(lhs);
        }
        let span = self.peek().span;
        if !self.in_type && is_place(&lhs) {
            self.advance();
            self.skip_newlines();
            let value = self.parse_cmp()?;
            return Ok(Expr::Assign {
                place: Box::new(lhs),
                value: Box::new(value),
                span,
            });
        }
        self.advance();
        self.skip_newlines();
        let rhs = self.parse_cmp()?;
        if self.at(&Tok::Eq) {
            return Err(Error::at(
                self.peek().span,
                "equality is not associative; parenthesize",
            ));
        }
        Ok(Expr::Eq(Box::new(lhs), Box::new(rhs), span))
    }

    fn parse_cmp(&mut self) -> Result<Expr> {
        let lhs = self.parse_bitor()?;
        let op = match self.peek().tok {
            Tok::Lt => BinOp::Lt,
            Tok::Le => BinOp::Le,
            Tok::Gt => BinOp::Gt,
            Tok::Ge => BinOp::Ge,
            Tok::EqEq => BinOp::Eq,
            Tok::Ne => BinOp::Ne,
            _ => return Ok(lhs),
        };
        let span = self.peek().span;
        self.advance();
        self.skip_newlines();
        let rhs = self.parse_bitor()?;
        if matches!(
            self.peek().tok,
            Tok::Lt | Tok::Le | Tok::Gt | Tok::Ge | Tok::EqEq | Tok::Ne
        ) {
            return Err(Error::at(
                self.peek().span,
                "comparison operators are not associative; parenthesize",
            ));
        }
        Ok(Expr::BinOp {
            op,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
            span,
        })
    }

    fn parse_bitor(&mut self) -> Result<Expr> {
        let mut lhs = self.parse_bitxor()?;
        while self.at(&Tok::Pipe) {
            let span = self.peek().span;
            self.advance();
            self.skip_newlines();
            let rhs = self.parse_bitxor()?;
            lhs = Expr::BinOp {
                op: BinOp::Or,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_bitxor(&mut self) -> Result<Expr> {
        let mut lhs = self.parse_bitand()?;
        while self.at(&Tok::Caret) {
            let span = self.peek().span;
            self.advance();
            self.skip_newlines();
            let rhs = self.parse_bitand()?;
            lhs = Expr::BinOp {
                op: BinOp::Xor,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_bitand(&mut self) -> Result<Expr> {
        let mut lhs = self.parse_shift()?;
        while self.at(&Tok::Amp) {
            let span = self.peek().span;
            self.advance();
            self.skip_newlines();
            let rhs = self.parse_shift()?;
            lhs = Expr::BinOp {
                op: BinOp::And,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_shift(&mut self) -> Result<Expr> {
        let mut lhs = self.parse_add()?;
        loop {
            let op = match self.peek().tok {
                Tok::Shl => BinOp::Shl,
                Tok::Shr => BinOp::Shr,
                _ => return Ok(lhs),
            };
            let span = self.peek().span;
            self.advance();
            self.skip_newlines();
            let rhs = self.parse_add()?;
            lhs = Expr::BinOp {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span,
            };
        }
    }

    fn parse_add(&mut self) -> Result<Expr> {
        let mut lhs = self.parse_mul()?;
        loop {
            let op = match self.peek().tok {
                Tok::Plus => BinOp::Add,
                Tok::Minus => BinOp::Sub,
                _ => return Ok(lhs),
            };
            let span = self.peek().span;
            self.advance();
            self.skip_newlines();
            let rhs = self.parse_mul()?;
            lhs = Expr::BinOp {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span,
            };
        }
    }

    fn parse_mul(&mut self) -> Result<Expr> {
        let mut lhs = self.parse_unary()?;
        loop {
            let op = match self.peek().tok {
                Tok::Star => BinOp::Mul,
                Tok::Slash => BinOp::Div,
                Tok::Percent => BinOp::Rem,
                _ => return Ok(lhs),
            };
            let span = self.peek().span;
            self.advance();
            self.skip_newlines();
            let rhs = self.parse_unary()?;
            lhs = Expr::BinOp {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span,
            };
        }
    }

    fn parse_unary(&mut self) -> Result<Expr> {
        if self.at(&Tok::Minus) {
            let span = self.peek().span;
            self.advance();
            self.skip_newlines();
            let inner = self.parse_unary()?;
            return Ok(Expr::Neg(Box::new(inner), span));
        }
        self.parse_app()
    }

    fn parse_app(&mut self) -> Result<Expr> {
        let mut f = self.parse_atom()?;
        loop {
            if self.at(&Tok::LBracket) || self.at(&Tok::LParen) {
                let span = self.peek().span;
                if self.at(&Tok::LBracket) {
                    if self.in_type || self.bracket_starts_call() {
                        let saved = self.in_type;
                        self.in_type = true;
                        let implicit = self.parse_args(Tok::LBracket, Tok::RBracket, true);
                        self.in_type = saved;
                        let implicit = implicit?;
                        let args = if self.at(&Tok::LParen) {
                            self.parse_args(Tok::LParen, Tok::RParen, false)?
                        } else {
                            Vec::new()
                        };
                        f = Expr::App {
                            f: Box::new(f),
                            implicit,
                            args,
                            span,
                        };
                    } else {
                        self.advance();
                        self.skip_newlines();
                        let index = self.parse_expr()?;
                        self.skip_newlines();
                        self.expect(&Tok::RBracket, "expected `]` after the index")?;
                        f = Expr::Index {
                            base: Box::new(f),
                            index: Box::new(index),
                            span,
                        };
                    }
                } else {
                    let args = self.parse_args(Tok::LParen, Tok::RParen, false)?;
                    f = Expr::App {
                        f: Box::new(f),
                        implicit: Vec::new(),
                        args,
                        span,
                    };
                }
                continue;
            }
            if self.at(&Tok::Dot) {
                let span = self.peek().span;
                self.advance();
                if let Tok::Numeral(n, None) = self.peek().tok {
                    self.advance();
                    f = Expr::Proj {
                        base: Box::new(f),
                        index: n as usize,
                        span,
                    };
                    continue;
                }
                let name = self.expect_ident("expected a field or method name after `.`")?;
                let is_method = self.at(&Tok::LParen)
                    || (self.at(&Tok::LBracket) && self.bracket_starts_call());
                if !is_method {
                    f = Expr::Field {
                        base: Box::new(f),
                        name,
                        span,
                    };
                    continue;
                }
                let implicit = if self.at(&Tok::LBracket) {
                    self.parse_args(Tok::LBracket, Tok::RBracket, true)?
                } else {
                    Vec::new()
                };
                if !self.at(&Tok::LParen) {
                    return Err(Error::at(
                        self.peek().span,
                        "a method call needs `(...)` arguments",
                    ));
                }
                let args = self.parse_args(Tok::LParen, Tok::RParen, false)?;
                f = Expr::Method {
                    receiver: Box::new(f),
                    name,
                    site: String::new(),
                    implicit,
                    args,
                    span,
                };
                continue;
            }
            break;
        }
        Ok(f)
    }

    /// True when a `[` at the cursor closes just before a `(`, so it is an
    /// implicit argument list (`f[T](x)`) rather than a subscript.
    fn bracket_starts_call(&self) -> bool {
        let mut depth = 0usize;
        let mut i = self.pos;
        while i < self.tokens.len() {
            match self.tokens[i].tok {
                Tok::LBracket => depth += 1,
                Tok::RBracket => {
                    depth -= 1;
                    if depth == 0 {
                        return matches!(self.tokens.get(i + 1).map(|t| &t.tok), Some(Tok::LParen));
                    }
                }
                Tok::Eof => return false,
                _ => {}
            }
            i += 1;
        }
        false
    }

    fn parse_args(&mut self, open: Tok, close: Tok, implicit: bool) -> Result<Vec<Expr>> {
        self.expect(&open, "expected an argument list")?;
        let mut args = Vec::new();
        if self.at(&close) {
            self.advance();
            if implicit {
                return Err(Error::at(
                    self.peek().span,
                    "an implicit argument list cannot be empty",
                ));
            }
            return Ok(args);
        }
        loop {
            args.push(self.parse_expr()?);
            if self.at(&Tok::Comma) {
                self.advance();
                self.skip_newlines();
                continue;
            }
            self.expect(&close, "expected the end of the argument list")?;
            break;
        }
        Ok(args)
    }

    fn parse_atom(&mut self) -> Result<Expr> {
        if self.at(&Tok::Amp) {
            let span = self.peek().span;
            self.advance();
            let mutable = self.at(&Tok::Mut);
            if mutable {
                self.advance();
            }
            self.skip_newlines();
            let inner = self.parse_atom()?;
            return Ok(Expr::Borrow {
                mutable,
                inner: Box::new(inner),
                span,
            });
        }
        match self.peek().tok.clone() {
            Tok::Ident(name) => {
                let span = self.peek().span;
                if name == "match" {
                    return Err(Error::at(span, "`match` was replaced by `if ... is ...`"));
                }
                self.advance();
                let mut segments = vec![name];
                while self.at(&Tok::ColonColon) {
                    self.advance();
                    segments.push(self.expect_ident("expected a name after `::`")?);
                }
                if self.record_literals && !self.in_type && self.at(&Tok::LBrace) {
                    let path = segments.join("::");
                    return self.parse_record_literal(path, span);
                }
                if segments.len() == 1 {
                    if segments[0] == "Refl" {
                        Ok(Expr::Refl(span))
                    } else {
                        Ok(Expr::Var(segments.remove(0), span))
                    }
                } else {
                    Ok(Expr::Path(segments, span))
                }
            }
            Tok::Numeral(n, suffix) => {
                let span = self.peek().span;
                self.advance();
                Ok(Expr::Numeral(n, suffix, span))
            }
            Tok::Float(text) => {
                let span = self.peek().span;
                self.advance();
                Ok(Expr::Float(text, span))
            }
            Tok::Str(s) => {
                let span = self.peek().span;
                self.advance();
                Ok(Expr::Str(s, span))
            }
            Tok::Bytes(b) => {
                let span = self.peek().span;
                self.advance();
                Ok(Expr::Bytes(b, span))
            }
            Tok::Type => {
                let span = self.peek().span;
                self.advance();
                let level = if let Tok::Numeral(n, suffix) = self.peek().tok {
                    if suffix.is_some() {
                        return Err(Error::at(
                            self.peek().span,
                            "a universe level cannot have a suffix",
                        ));
                    }
                    self.advance();
                    n as u32
                } else {
                    0
                };
                Ok(Expr::Type(level, span))
            }
            Tok::Prop => {
                let span = self.peek().span;
                self.advance();
                Ok(Expr::Prop(span))
            }
            Tok::LParen => {
                let span = self.peek().span;
                self.advance();
                self.skip_newlines();
                let first = self.parse_expr()?;
                if self.at(&Tok::Comma) {
                    let mut items = vec![first];
                    while self.at(&Tok::Comma) {
                        self.advance();
                        self.skip_newlines();
                        if self.at(&Tok::RParen) {
                            break;
                        }
                        items.push(self.parse_expr()?);
                    }
                    self.skip_newlines();
                    self.expect(&Tok::RParen, "expected `)` after tuple")?;
                    if items.len() < 2 {
                        return Err(Error::at(span, "a tuple needs at least two components"));
                    }
                    return Ok(Expr::Tup(items, span));
                }
                if self.at(&Tok::Colon) {
                    self.advance();
                    self.skip_newlines();
                    let ty = self.parse_type_expr()?;
                    self.expect(&Tok::RParen, "expected `)` after ascription")?;
                    Ok(Expr::Ascribe(Box::new(first), Box::new(ty), span))
                } else {
                    self.expect(&Tok::RParen, "expected `)`")?;
                    Ok(Expr::Paren(Box::new(first), span))
                }
            }
            Tok::LBrace => {
                let b = self.parse_block()?;
                Ok(Expr::Block(b))
            }
            Tok::If => self.parse_if(),
            Tok::Fn => self.parse_fn_expr(),
            _ => Err(Error::at(self.peek().span, "expected an expression")),
        }
    }

    /// The ultimate conditional: `if <cond> { ... } else { ... }`, with the
    /// MLscript-style split form `if x is A { ... } B { ... } else { ... }`.
    /// Conditions are lowered to ordinary matches before resolution, so the
    /// elaborator and kernel keep their existing exhaustiveness checking.
    fn parse_if(&mut self) -> Result<Expr> {
        let span = self.peek().span;
        self.expect(&Tok::If, "expected `if`")?;
        self.skip_newlines();
        let saved_literals = self.record_literals;
        self.record_literals = false;
        let head = self.parse_cond();
        self.record_literals = saved_literals;
        let head = head?;
        self.skip_newlines();
        let then_expr = self.parse_if_block()?;
        match split_head(&head) {
            Some((subject, pattern, guard)) => {
                let mut clauses = vec![Clause {
                    pattern,
                    guard,
                    body: then_expr,
                }];
                loop {
                    let before = self.pos;
                    self.skip_newlines();
                    if self.at(&Tok::Else) {
                        break;
                    }
                    if self.at(&Tok::Eof) || self.at(&Tok::RBrace) {
                        self.pos = before;
                        break;
                    }
                    match self.parse_clause()? {
                        Some(clause) => clauses.push(clause),
                        None => {
                            self.pos = before;
                            break;
                        }
                    }
                }
                let else_expr = if self.at(&Tok::Else) {
                    self.advance();
                    self.skip_newlines();
                    Some(self.parse_if_block()?)
                } else {
                    None
                };
                match clauses.last() {
                    Some(last) if else_expr.is_none() && last.guard.is_some() => {
                        return Err(Error::at(
                            last.pattern.span(),
                            "the last clause has a guard, so the conditional is not \
                             exhaustive; add an `else` branch",
                        ));
                    }
                    _ => {}
                }
                lower_chain(clauses, else_expr, span, &subject)
            }
            None => {
                self.skip_newlines();
                self.expect(&Tok::Else, "a conditional test needs an `else` branch")?;
                self.skip_newlines();
                let else_expr = if self.at(&Tok::If) {
                    self.parse_if()?
                } else {
                    self.parse_if_block()?
                };
                Ok(lower_cond(&head, then_expr, else_expr, span))
            }
        }
    }

    fn parse_if_block(&mut self) -> Result<Expr> {
        Ok(Expr::Block(self.parse_block()?))
    }

    /// One continuation clause of a split conditional: `<pattern> [and <cond>] { ... }`.
    /// Returns `None` when the tokens do not form a clause, in which case the
    /// parser position is restored and the conditional ends.
    fn parse_clause(&mut self) -> Result<Option<Clause>> {
        let saved = self.pos;
        let pattern = match self.parse_pattern() {
            Ok(pattern) => pattern,
            Err(_) => {
                self.pos = saved;
                return Ok(None);
            }
        };
        if is_binding_pattern(&pattern) {
            self.pos = saved;
            return Ok(None);
        }
        self.skip_newlines();
        let guard = if self.at(&Tok::And) {
            self.advance();
            self.skip_newlines();
            match self.parse_cond() {
                Ok(cond) => Some(cond),
                Err(e) => {
                    self.pos = saved;
                    return Err(e);
                }
            }
        } else {
            None
        };
        self.skip_newlines();
        if !self.at(&Tok::LBrace) {
            self.pos = saved;
            return Ok(None);
        }
        let body = self.parse_if_block()?;
        Ok(Some(Clause {
            pattern,
            guard,
            body,
        }))
    }

    fn parse_cond(&mut self) -> Result<Cond> {
        self.parse_cond_or()
    }

    fn parse_cond_or(&mut self) -> Result<Cond> {
        let mut lhs = self.parse_cond_and()?;
        loop {
            self.skip_newlines();
            if !self.at(&Tok::Or) {
                return Ok(lhs);
            }
            self.advance();
            self.skip_newlines();
            let rhs = self.parse_cond_and()?;
            lhs = Cond::Or(Box::new(lhs), Box::new(rhs));
        }
    }

    fn parse_cond_and(&mut self) -> Result<Cond> {
        let mut lhs = self.parse_cond_atom()?;
        loop {
            self.skip_newlines();
            if !self.at(&Tok::And) {
                return Ok(lhs);
            }
            self.advance();
            self.skip_newlines();
            let rhs = self.parse_cond_atom()?;
            lhs = Cond::And(Box::new(lhs), Box::new(rhs));
        }
    }

    fn parse_cond_atom(&mut self) -> Result<Cond> {
        let span = self.peek().span;
        if self.at(&Tok::Bang) {
            self.advance();
            self.skip_newlines();
            let inner = self.parse_cond_atom()?;
            if cond_has_binding(&inner) {
                return Err(Error::at(span, "`!` cannot negate a `let` binding"));
            }
            return Ok(Cond::Not(Box::new(inner), span));
        }
        if self.at(&Tok::LParen) {
            let saved = self.pos;
            self.advance();
            self.skip_newlines();
            if let Ok(inner) = self.parse_cond() {
                self.skip_newlines();
                if self.at(&Tok::RParen) {
                    self.advance();
                    self.skip_newlines();
                    if self.at(&Tok::LBrace) || self.at(&Tok::And) || self.at(&Tok::Or) {
                        return Ok(inner);
                    }
                }
            }
            self.pos = saved;
        }
        if self.at(&Tok::Let) {
            self.advance();
            let name = self.expect_ident("expected a name after `let`")?;
            let ty = if self.at(&Tok::Colon) {
                self.advance();
                self.skip_newlines();
                Some(self.parse_annotation()?)
            } else {
                None
            };
            self.expect(&Tok::Eq, "expected `=` after the binding name")?;
            self.skip_newlines();
            let value = self.parse_expr()?;
            self.skip_newlines();
            if !self.at(&Tok::And) {
                return Err(Error::at(
                    span,
                    "a `let` binding in a condition must be followed by `and`",
                ));
            }
            return Ok(Cond::Atom {
                kind: Box::new(CondAtom::Let { name, ty, value }),
                span,
            });
        }
        let subject = self.parse_expr()?;
        self.skip_newlines();
        if self.at(&Tok::Is) {
            self.advance();
            self.skip_newlines();
            let pattern = self.parse_pattern()?;
            validate_is_pattern(&pattern)?;
            Ok(Cond::Atom {
                kind: Box::new(CondAtom::Test {
                    subject,
                    pattern: Some(pattern),
                }),
                span,
            })
        } else {
            Ok(Cond::Atom {
                kind: Box::new(CondAtom::Test {
                    subject,
                    pattern: None,
                }),
                span,
            })
        }
    }

    fn parse_pattern(&mut self) -> Result<Pattern> {
        let span = self.peek().span;
        match self.peek().tok.clone() {
            Tok::Underscore => {
                self.advance();
                if self.at(&Tok::LParen) {
                    self.advance();
                    let mut pats = Vec::new();
                    if self.at(&Tok::RParen) {
                        self.advance();
                    } else {
                        loop {
                            pats.push(self.parse_pattern()?);
                            if self.at(&Tok::Comma) {
                                self.advance();
                                continue;
                            }
                            self.expect(&Tok::RParen, "expected `)` after pattern")?;
                            break;
                        }
                    }
                    Ok(Pattern::Ctor("_".to_string(), pats, span))
                } else {
                    Ok(Pattern::Wild(span))
                }
            }
            Tok::LParen => {
                self.advance();
                self.skip_newlines();
                let mut items = vec![self.parse_pattern()?];
                if !self.at(&Tok::Comma) {
                    return Err(Error::at(
                        span,
                        "a tuple pattern needs at least two components",
                    ));
                }
                while self.at(&Tok::Comma) {
                    self.advance();
                    self.skip_newlines();
                    if self.at(&Tok::RParen) {
                        break;
                    }
                    items.push(self.parse_pattern()?);
                }
                self.skip_newlines();
                self.expect(&Tok::RParen, "expected `)` after tuple pattern")?;
                if items.len() < 2 {
                    return Err(Error::at(
                        span,
                        "a tuple pattern needs at least two components",
                    ));
                }
                Ok(Pattern::Tup(items, span))
            }
            Tok::Ident(name) => {
                self.advance();
                let mut segments = vec![name];
                while self.at(&Tok::ColonColon) {
                    self.advance();
                    segments.push(self.expect_ident("expected a name after `::`")?);
                }
                if self.at(&Tok::LParen) {
                    self.advance();
                    let mut pats = Vec::new();
                    if self.at(&Tok::RParen) {
                        self.advance();
                    } else {
                        loop {
                            pats.push(self.parse_pattern()?);
                            if self.at(&Tok::Comma) {
                                self.advance();
                                continue;
                            }
                            self.expect(&Tok::RParen, "expected `)` after pattern")?;
                            break;
                        }
                    }
                    Ok(Pattern::Ctor(segments.join("::"), pats, span))
                } else if segments.len() > 1 {
                    Ok(Pattern::Ctor(segments.join("::"), Vec::new(), span))
                } else {
                    Ok(Pattern::Var(segments.remove(0), span))
                }
            }
            _ => Err(Error::at(self.peek().span, "expected a pattern")),
        }
    }

    fn peek(&self) -> &Token {
        &self.tokens[self.pos]
    }

    fn peek2(&self) -> &Token {
        &self.tokens[(self.pos + 1).min(self.tokens.len() - 1)]
    }

    fn advance(&mut self) {
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
    }

    fn at(&self, t: &Tok) -> bool {
        &self.peek().tok == t
    }

    fn skip_newlines(&mut self) {
        while self.at(&Tok::Newline) {
            self.advance();
        }
    }

    fn expect(&mut self, t: &Tok, msg: &str) -> Result<()> {
        if self.at(t) {
            self.advance();
            Ok(())
        } else {
            Err(Error::at(self.peek().span, msg))
        }
    }

    fn expect_ident(&mut self, msg: &str) -> Result<String> {
        match self.peek().tok.clone() {
            Tok::Ident(s) => {
                self.advance();
                Ok(s)
            }
            _ => Err(Error::at(self.peek().span, msg)),
        }
    }
}

/// A parsed condition of the ultimate conditional. Lowering happens before
/// resolution; `Cond` never reaches the elaborator.
#[derive(Clone)]
enum Cond {
    Atom { kind: Box<CondAtom>, span: Span },
    Not(Box<Cond>, Span),
    And(Box<Cond>, Box<Cond>),
    Or(Box<Cond>, Box<Cond>),
}

#[derive(Clone)]
enum CondAtom {
    Test {
        subject: Expr,
        pattern: Option<Pattern>,
    },
    Let {
        name: String,
        ty: Option<Expr>,
        value: Expr,
    },
}

/// One continuation clause of a split conditional.
#[derive(Clone)]
struct Clause {
    pattern: Pattern,
    guard: Option<Cond>,
    body: Expr,
}

fn is_binding_pattern(pattern: &Pattern) -> bool {
    match pattern {
        Pattern::Var(name, _) => !name
            .chars()
            .next()
            .map(|c| c.is_uppercase())
            .unwrap_or(false),
        _ => false,
    }
}

fn is_irrefutable_pattern(pattern: &Pattern) -> bool {
    match pattern {
        Pattern::Wild(_) => true,
        Pattern::Var(name, _) => !name
            .chars()
            .next()
            .map(|c| c.is_uppercase())
            .unwrap_or(false),
        Pattern::Ctor(_, _, _) | Pattern::Tup(_, _) => false,
    }
}

fn validate_is_pattern(pattern: &Pattern) -> Result<()> {
    match pattern {
        Pattern::Wild(span) => Err(Error::at(
            *span,
            "an `is` test needs a constructor pattern, not `_`",
        )),
        Pattern::Tup(_, span) => Err(Error::at(
            *span,
            "tuple patterns are not supported in an `is` test",
        )),
        Pattern::Var(_, span) if is_irrefutable_pattern(pattern) => Err(Error::at(
            *span,
            "a binding pattern is irrefutable; use `let` instead",
        )),
        _ => Ok(()),
    }
}

/// If the head condition starts with `subject is pattern`, split it into the
/// shared subject, the first clause pattern, and the guards that follow it.
fn cond_has_binding(cond: &Cond) -> bool {
    match cond {
        Cond::Atom { kind, .. } => matches!(**kind, CondAtom::Let { .. }),
        Cond::Not(inner, _) => cond_has_binding(inner),
        Cond::And(left, right) | Cond::Or(left, right) => {
            cond_has_binding(left) || cond_has_binding(right)
        }
    }
}

fn split_head(cond: &Cond) -> Option<(Expr, Pattern, Option<Cond>)> {
    match cond {
        Cond::Atom { kind, .. } => match &**kind {
            CondAtom::Test {
                subject,
                pattern: Some(pattern),
            } => Some((subject.clone(), pattern.clone(), None)),
            _ => None,
        },
        Cond::And(left, right) => match split_head(left) {
            Some((subject, pattern, guard)) => {
                let guard = match guard {
                    None => (**right).clone(),
                    Some(guard) => Cond::And(Box::new(guard), right.clone()),
                };
                Some((subject, pattern, Some(guard)))
            }
            None => None,
        },
        _ => None,
    }
}

fn cond_is_var(cond_subject: &Expr) -> bool {
    matches!(cond_subject, Expr::Var(_, _))
}

/// Lower a split conditional into a match with one arm per clause. Without a
/// trailing `else` the match has no fallback arm, so the elaborator still
/// checks exhaustiveness exactly as it does for a source `match`.
fn lower_chain(
    clauses: Vec<Clause>,
    else_expr: Option<Expr>,
    span: Span,
    subject: &Expr,
) -> Result<Expr> {
    let has_guard = clauses.iter().any(|clause| clause.guard.is_some());
    let needs_temp = has_guard && clauses.len() > 1 && !cond_is_var(subject);
    let name = format!("$if{}_{}", span.line, span.col);
    let scrut = if needs_temp {
        Expr::Var(name.clone(), span)
    } else {
        subject.clone()
    };
    let match_expr = lower_clauses(&clauses, &scrut, else_expr, span);
    if needs_temp {
        let binding = Stmt::Let(Binding {
            name,
            ty: None,
            value: subject.clone(),
            span,
            mutable: false,
        });
        Ok(Expr::Block(Block {
            stmts: vec![binding],
            tail: Box::new(match_expr),
            span,
        }))
    } else {
        Ok(match_expr)
    }
}

fn lower_clauses(clauses: &[Clause], subject: &Expr, else_expr: Option<Expr>, span: Span) -> Expr {
    let mut arms = Vec::with_capacity(clauses.len() + 1);
    for (index, clause) in clauses.iter().enumerate() {
        // Only a guarded clause needs the remaining chain as its fallback.
        // Building it for every clause would be exponential in the number of
        // clauses, since each suffix is itself lowered from scratch.
        let body = match &clause.guard {
            None => clause.body.clone(),
            Some(guard) => {
                let rest = if index + 1 < clauses.len() {
                    Some(lower_clauses(
                        &clauses[index + 1..],
                        subject,
                        else_expr.clone(),
                        span,
                    ))
                } else {
                    else_expr.clone()
                };
                match rest {
                    Some(rest) => lower_cond(guard, clause.body.clone(), rest, span),
                    None => clause.body.clone(),
                }
            }
        };
        arms.push(Arm {
            pattern: clause.pattern.clone(),
            body,
            span: clause.pattern.span(),
        });
    }
    if let Some(else_expr) = else_expr {
        arms.push(Arm {
            pattern: Pattern::Wild(span),
            body: else_expr,
            span,
        });
    }
    Expr::Match(Box::new(subject.clone()), arms, span)
}

fn lower_cond(cond: &Cond, then_expr: Expr, else_expr: Expr, span: Span) -> Expr {
    match cond {
        Cond::Atom {
            kind,
            span: atom_span,
        } => match &**kind {
            CondAtom::Test { subject, pattern } => match pattern {
                None => bool_match(subject.clone(), then_expr, else_expr, *atom_span),
                Some(pattern) => Expr::Match(
                    Box::new(subject.clone()),
                    vec![
                        Arm {
                            pattern: pattern.clone(),
                            body: then_expr,
                            span: pattern.span(),
                        },
                        Arm {
                            pattern: Pattern::Wild(span),
                            body: else_expr,
                            span,
                        },
                    ],
                    span,
                ),
            },
            CondAtom::Let { name, ty, value } => Expr::Block(Block {
                stmts: vec![Stmt::Let(Binding {
                    name: name.clone(),
                    ty: ty.clone(),
                    value: value.clone(),
                    span: *atom_span,
                    mutable: false,
                })],
                tail: Box::new(then_expr),
                span: *atom_span,
            }),
        },
        Cond::Not(inner, not_span) => lower_cond(inner, else_expr, then_expr, *not_span),
        Cond::And(left, right) => lower_cond(
            left,
            lower_cond(right, then_expr.clone(), else_expr.clone(), span),
            else_expr,
            span,
        ),
        Cond::Or(left, right) => lower_cond(
            left,
            then_expr.clone(),
            lower_cond(right, then_expr, else_expr, span),
            span,
        ),
    }
}

fn bool_match(subject: Expr, then_expr: Expr, else_expr: Expr, span: Span) -> Expr {
    Expr::Match(
        Box::new(subject),
        vec![
            Arm {
                pattern: Pattern::Var("True".to_string(), span),
                body: then_expr,
                span,
            },
            Arm {
                pattern: Pattern::Var("False".to_string(), span),
                body: else_expr,
                span,
            },
        ],
        span,
    )
}

fn is_place(expr: &Expr) -> bool {
    match expr {
        Expr::Index { .. } | Expr::Field { .. } | Expr::Proj { .. } => true,
        Expr::Paren(inner, _) => is_place(inner),
        _ => false,
    }
}

/// `&T` is a parameter marker. Because `&` is parsed as an atom, `&Vec[T]`
/// arrives as `App(Borrow(Vec), [T])`; reattach the marker to the whole type.
fn split_param_mode(ty: Expr) -> (ParamMode, Expr) {
    match ty {
        Expr::Borrow {
            mutable,
            inner,
            span: _,
        } => (
            if mutable {
                ParamMode::MutBorrowed
            } else {
                ParamMode::Borrowed
            },
            *inner,
        ),
        Expr::App {
            f,
            implicit,
            args,
            span,
        } => match *f {
            Expr::Borrow {
                mutable,
                inner,
                span: _,
            } => (
                if mutable {
                    ParamMode::MutBorrowed
                } else {
                    ParamMode::Borrowed
                },
                Expr::App {
                    f: inner,
                    implicit,
                    args,
                    span,
                },
            ),
            other => (
                ParamMode::Owned,
                Expr::App {
                    f: Box::new(other),
                    implicit,
                    args,
                    span,
                },
            ),
        },
        other => (ParamMode::Owned, other),
    }
}
