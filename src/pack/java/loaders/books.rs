//! The piles of books of Supplementaries.

use crate::math::{Matrix, Vec3};
use crate::model::custom::{in_blocks, ModelBuilder};
use crate::nbt::Compound;
use crate::session::Session;
use crate::util::java::JavaRandom;
use crate::util::json::{self, ObjectExt};
use std::f32::consts::{FRAC_PI_2, PI};

const MAX_BOOKS: usize = 4;

/// The names of the models that a book can have.
fn models(session: &Session, book: &Compound) -> Vec<String> {
    let id = book.str("id").unwrap_or("minecraft:book");
    let kind = match id.rsplit(':').next().unwrap_or(id) {
        "book" => "normal_book",
        "ancient_tome" => "tome",
        other => other,
    };
    let visuals = ["supplementaries:normal_book", &format!("supplementaries:{kind}")].map(|name| {
        let file = session.resource(name, "placeable_books_visuals", "assets", ".json")?;
        json::read_optional(&file)
    });
    let components = book.compound("components");
    let has_component = |name: &String| components.is_some_and(|c| c.contains(name));
    let of_visuals = |value: &json::Value| -> Option<Vec<String>> {
        let variant = value.get_array("variants")?.iter().find(|variant| {
            variant.get_object("item_components").is_none_or(|needed| needed.keys().all(has_component))
        })?;
        let models = variant.get_array("models")?;
        Some(models.iter().filter_map(|m| m.get_text("model")).collect())
    };
    let found = visuals.iter().rev().flatten().find_map(of_visuals);
    found.unwrap_or_else(|| vec!["supplementaries:block/books/book_brown".to_owned()])
}

/// The movement along X and Z before each book, and how far it leans.
const fn standing(count: usize) -> &'static [(f32, f32, f32)] {
    const LEAN: f32 = 0.196_349_55;
    match count {
        0 | 1 => &[(0.0, 0.0, 0.0)],
        2 => &[(-0.1875, 0.0, 0.0), (0.3125, 0.0625, LEAN)],
        3 => &[(-0.3125, 0.0, 0.0), (0.25, -0.0625, 0.0), (0.3125, 0.0625, LEAN)],
        _ => &[(-0.375, 0.0, 0.0), (0.25, -0.0625, 0.0), (0.25, 0.0625, 0.0), (0.25, -0.0625, 0.0)],
    }
}

fn block_seed(x: i32, y: i32, z: i32) -> i64 {
    (i64::from(x) & 0x3FF_FFFF) << 38 | (i64::from(z) & 0x3FF_FFFF) << 12 | (i64::from(y) & 0xFFF)
}

pub fn build(out: &mut ModelBuilder) {
    let data = out.properties();
    let session = out.ctx.session;
    let items = data.list("Items").into_iter().flatten().filter_map(|i| i.as_compound());
    let mut books: Vec<&Compound> = items.filter(|i| i.contains("id")).take(MAX_BOOKS).collect();
    // Piles created with the world have not decided on their books yet.
    let unknown = Compound::new();
    if books.is_empty() {
        let count = data.i32("books").unwrap_or(1).clamp(1, MAX_BOOKS as i32);
        books = vec![&unknown; count as usize];
    }

    let pos = out.ctx.pos;
    let seed = block_seed(pos.x, pos.y - 2, pos.z);
    let is_standing = out.ctx.state.name.ends_with("_horizontal");
    let axis = |x, y, z, angle| Matrix::axis_angle(Vec3::new(x, y, z), angle);
    let move_by = |x, y, z| Matrix::translate(Vec3::new(x, y, z));
    let mut place = match is_standing {
        true => {
            let facing = match data.str("facing") {
                Some("south") => PI,
                Some("west") => FRAC_PI_2,
                Some("east") => -FRAC_PI_2,
                _ => 0.0,
            };
            move_by(0.5, 0.5, 0.5) * (axis(0.0, 1.0, 0.0, facing) * move_by(-0.5, -0.6875, -0.5))
        }
        false => move_by(0.0, -0.375, 0.0),
    };
    let mut previous = String::new();
    for (index, book) in books.iter().enumerate() {
        let mut random = JavaRandom::new(seed);
        (0..index).for_each(|_| {
            random.next_int();
        });
        let angle = random.next_int_bound(32) as f32 * PI / 16.0;
        let mut names = models(session, book);
        if names.len() > 1 {
            names.retain(|name| *name != previous);
        }
        previous = names.swap_remove(random.next_int_bound(names.len() as i32) as usize);
        let (angle, lean) = match is_standing {
            true => {
                let (x, z, lean) = standing(books.len())[index];
                place = place * move_by(x, 0.0, z);
                (0.0, lean)
            }
            false => (angle, -FRAC_PI_2),
        };
        let turned = axis(0.0, 0.0, 1.0, lean) * axis(1.0, 0.0, 0.0, angle);
        let matrix = place * (move_by(0.5, 0.5, 0.5) * (turned * move_by(-0.5, -0.3125, -0.5)));
        out.add_at(&session.models.get(session, &previous, false), &in_blocks(matrix));
        if !is_standing {
            place = move_by(0.0, 0.25, 0.0) * place;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_book_has_a_place() {
        for count in 1..=MAX_BOOKS {
            assert_eq!(standing(count).len(), count);
        }
        assert_eq!(block_seed(1, -1, 0), 1 << 38 | 0xFFF);
    }
}
