//! Every name in the source gets a number, so comparing them is cheap.

use std::collections::HashMap;

pub type Sym = u32;

#[derive(Default)]
pub struct Names {
    numbers: HashMap<Box<str>, Sym>,
    texts: Vec<Box<str>>,
}

impl Names {
    pub fn add(&mut self, text: &str) -> Sym {
        if let Some(number) = self.numbers.get(text) {
            return *number;
        }
        let number = self.texts.len() as Sym;
        self.numbers.insert(text.into(), number);
        self.texts.push(text.into());
        number
    }

    pub fn find(&self, text: &str) -> Option<Sym> {
        self.numbers.get(text).copied()
    }

    pub fn text(&self, name: Sym) -> &str {
        self.texts.get(name as usize).map_or("?", |t| t)
    }

    pub fn count(&self) -> usize {
        self.texts.len()
    }
}
