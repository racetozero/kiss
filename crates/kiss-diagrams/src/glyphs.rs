//! The characters of lines and boxes.

pub const ACROSS: char = '─';
pub const UPRIGHT: char = '│';
pub const CORNER_TL: char = '┌';
pub const CORNER_TR: char = '┐';
pub const CORNER_BL: char = '└';
pub const CORNER_BR: char = '┘';
pub const TEE_RIGHT: char = '├';
pub const TEE_LEFT: char = '┤';
pub const TEE_DOWN: char = '┬';
pub const TEE_UP: char = '┴';
pub const CROSS: char = '┼';
pub const HEAD_UP: char = '▴';
pub const HEAD_RIGHT: char = '▸';
pub const HEAD_DOWN: char = '▾';
pub const HEAD_LEFT: char = '◂';

/// Corners of a frame: top left, top right, bottom left, bottom right.
pub type Corners = [char; 4];
pub const SQUARE: Corners = [CORNER_TL, CORNER_TR, CORNER_BL, CORNER_BR];
pub const ROUND: Corners = ['╭', '╮', '╰', '╯'];
