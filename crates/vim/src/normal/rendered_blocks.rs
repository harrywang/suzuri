// SUZURI: Live preview draws tables, images and front matter as one block, and a selection inside
// a block resolves to all of it, so `x` deleted a whole table. Commands that work on characters
// show the block's source first. Commands that work on lines do not: a rendered block is one line
// to `j`, so `dd` takes all of it. Joining and rewrapping are the exception, since they would run
// all the rows of a table together.

use std::any::TypeId;

use gpui::Context;

use crate::{
    Vim, normal,
    normal::substitute,
    replace,
    state::{Mode, Operator},
    visual,
};

impl Vim {
    pub(crate) fn show_source_before_edit(&mut self, cx: &mut Context<Self>) {
        self.update_editor(cx, |_, editor, cx| editor.prepare_edit(cx));
    }

    pub(crate) fn show_source_before_operator(
        &mut self,
        operator: Option<&Operator>,
        linewise: bool,
        cx: &mut Context<Self>,
    ) {
        if operator.is_some_and(|operator| !linewise || *operator == Operator::Rewrap) {
            self.show_source_before_edit(cx);
        }
    }

    pub(crate) fn show_source_before_action<A: 'static>(&mut self, cx: &mut Context<Self>) {
        let needs_source = [
            TypeId::of::<normal::ChangeCase>(),
            TypeId::of::<normal::ChangeToEndOfLine>(),
            TypeId::of::<normal::ConvertToLowerCase>(),
            TypeId::of::<normal::ConvertToRot13>(),
            TypeId::of::<normal::ConvertToRot47>(),
            TypeId::of::<normal::ConvertToUpperCase>(),
            TypeId::of::<normal::DeleteLeft>(),
            TypeId::of::<normal::DeleteRight>(),
            TypeId::of::<normal::DeleteToEndOfLine>(),
            TypeId::of::<normal::InsertAfter>(),
            TypeId::of::<normal::InsertEndOfLine>(),
            TypeId::of::<normal::InsertFirstNonWhitespace>(),
            TypeId::of::<normal::JoinLines>(),
            TypeId::of::<normal::JoinLinesNoWhitespace>(),
            TypeId::of::<normal::YankToEndOfLine>(),
            TypeId::of::<replace::ToggleReplace>(),
            TypeId::of::<substitute::Substitute>(),
            TypeId::of::<visual::ToggleVisual>(),
            TypeId::of::<visual::ToggleVisualBlock>(),
        ]
        .contains(&TypeId::of::<A>());
        if needs_source && self.mode != Mode::VisualLine {
            self.show_source_before_edit(cx);
        }
    }

    /// Operators that act on the next typed character instead of a motion.
    pub(crate) fn show_source_before_input(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.active_operator(),
            Some(
                Operator::Replace
                    | Operator::AddSurrounds { target: Some(_) }
                    | Operator::ChangeSurrounds { .. }
                    | Operator::DeleteSurrounds
            )
        ) && self.mode == Mode::Normal
        {
            self.show_source_before_edit(cx);
        }
    }
}
