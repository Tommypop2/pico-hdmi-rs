//! A low-poly cottage and its texture, both built at compile time.

use crate::rgb565;

#[derive(Clone, Copy)]
pub struct Vertex {
    pub position: [f32; 3],
    /// In texels.
    pub uv: [f32; 2],
}

// ---- Texture ----------------------------------------------------------------

/// Tiles are square and sit side by side in the texture. On screen a texel
/// covers about two pixels: any smaller and thin lines flicker as they move.
const TILE: usize = 16;
const TILE_COUNT: usize = 8;
pub const TEXTURE_WIDTH: usize = TILE * TILE_COUNT;
pub const TEXTURE_HEIGHT: usize = TILE;

#[derive(Clone, Copy)]
enum Tile {
    Grass,
    Soil,
    Brick,
    Window,
    Door,
    Roof,
    Wood,
    Leaves,
}

/// In RAM, which saves about 3% of the frame time over flash.
#[unsafe(link_section = ".data.texture")]
pub static TEXTURE: [u16; TEXTURE_WIDTH * TEXTURE_HEIGHT] = {
    let mut texels = [0; TEXTURE_WIDTH * TEXTURE_HEIGHT];
    let mut i = 0;
    while i < texels.len() {
        let (x, y) = (i % TEXTURE_WIDTH, i / TEXTURE_WIDTH);
        texels[i] = texel(x / TILE, x % TILE, y);
        i += 1;
    }
    texels
};

/// Averages 2x2 pixels of the artwork, which softens its lines.
const fn texel(tile: usize, x: usize, y: usize) -> u16 {
    let (x, y) = (x * 2, y * 2);
    let pixels = [
        artwork(tile, x, y),
        artwork(tile, x + 1, y),
        artwork(tile, x, y + 1),
        artwork(tile, x + 1, y + 1),
    ];
    let (mut r, mut g, mut b) = (0, 0, 0);
    let mut i = 0;
    while i < pixels.len() {
        r += pixels[i] >> 11;
        g += pixels[i] >> 5 & 0x3f;
        b += pixels[i] & 0x1f;
        i += 1;
    }
    (r / 4) << 11 | (g / 4) << 5 | (b / 4)
}

/// Colour of a pixel in a 32x32 tile, with `y` running down from the top.
const fn artwork(tile: usize, x: usize, y: usize) -> u16 {
    const GRASS: usize = Tile::Grass as usize;
    const SOIL: usize = Tile::Soil as usize;
    const WINDOW: usize = Tile::Window as usize;
    const DOOR: usize = Tile::Door as usize;
    const ROOF: usize = Tile::Roof as usize;
    const WOOD: usize = Tile::Wood as usize;
    const LEAVES: usize = Tile::Leaves as usize;

    let n = noise(x, y);
    match tile {
        GRASS => rgb565(70 + n, 140 + n, 50),
        SOIL if y < 6 + (x * 5 % 7) / 2 => rgb565(60 + n, 120 + n, 45),
        SOIL => rgb565(110 + n, 75 + n, 45),
        WINDOW if x >= 8 && x < 24 && y >= 8 && y < 24 => {
            let frame = x < 10 || x >= 22 || y < 10 || y >= 22 || x / 2 == 8 || y / 2 == 8;
            if frame {
                rgb565(240, 235, 220)
            } else {
                rgb565(255, 215 - y as u8 * 2, 100)
            }
        }
        DOOR if x >= 8 && x < 24 && y >= 5 => {
            if x < 10 || x >= 22 || y < 7 {
                rgb565(240, 235, 220)
            } else if x >= 19 && x < 21 && y >= 18 && y < 20 {
                rgb565(250, 210, 80)
            } else {
                rgb565(40, 95 + n, 110 + n)
            }
        }
        ROOF => {
            if is_joint(x, y) {
                rgb565(55, 45, 65)
            } else {
                rgb565(95 + n, 80 + n, 115 + n)
            }
        }
        WOOD if x.is_multiple_of(8) => rgb565(70, 45, 30),
        WOOD => rgb565(115 + n, 80 + n, 50),
        // Darker towards the skirt.
        LEAVES => rgb565(30 + n, 130 + n - y as u8 * 2, 60),
        // Bricks, including around the window and door.
        _ => {
            if is_joint(x, y) {
                rgb565(205, 195, 180)
            } else {
                rgb565(170 + n, 75 + n, 60)
            }
        }
    }
}

/// Gaps between staggered bricks or roof tiles.
const fn is_joint(x: usize, y: usize) -> bool {
    let row = y / 4;
    y % 4 == 3 || (x + row % 2 * 4).is_multiple_of(8)
}

/// Speckle, from 0 to 23.
const fn noise(x: usize, y: usize) -> u8 {
    let hash = (x as u32)
        .wrapping_mul(374_761_393)
        .wrapping_add((y as u32).wrapping_mul(668_265_263));
    let hash = (hash ^ (hash >> 13)).wrapping_mul(1_274_126_177);
    ((hash >> 16) % 24) as u8
}

// ---- Mesh -------------------------------------------------------------------

pub static MESH: [[Vertex; 3]; 174] = cottage();

/// Collects triangles, wound anticlockwise as seen from outside.
struct Builder<const N: usize> {
    triangles: [[Vertex; 3]; N],
    len: usize,
}

impl<const N: usize> Builder<N> {
    const fn triangle(&mut self, positions: [[f32; 3]; 3], uvs: [[f32; 2]; 3], tile: Tile) {
        let mut i = 0;
        while i < 3 {
            // Stay half a texel inside the tile, clear of its neighbours.
            let inset = (TILE - 1) as f32;
            self.triangles[self.len][i] = Vertex {
                position: positions[i],
                uv: [
                    (tile as usize * TILE) as f32 + 0.5 + uvs[i][0] * inset,
                    0.5 + uvs[i][1] * inset,
                ],
            };
            i += 1;
        }
        self.len += 1;
    }

    /// A tile with its corners at top left, bottom left, bottom right and top right.
    const fn quad(&mut self, [a, b, c, d]: [[f32; 3]; 4], tile: Tile) {
        self.triangle([a, b, c], [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0]], tile);
        self.triangle([a, c, d], [[0.0, 0.0], [1.0, 1.0], [1.0, 0.0]], tile);
    }

    /// A row of tiles filling a quad from left to right.
    const fn row<const TILES: usize>(&mut self, [a, b, c, d]: [[f32; 3]; 4], tiles: [Tile; TILES]) {
        let mut i = 0;
        while i < TILES {
            let left = i as f32 / TILES as f32;
            let right = (i + 1) as f32 / TILES as f32;
            let corners = [
                mix(a, d, left),
                mix(b, c, left),
                mix(b, c, right),
                mix(a, d, right),
            ];
            self.quad(corners, tiles[i]);
            i += 1;
        }
    }

    /// The four sides of a box, one row of tiles each: front, right, back, left.
    const fn walls<const W: usize, const D: usize>(
        &mut self,
        [x0, y0, z0]: [f32; 3],
        [x1, y1, z1]: [f32; 3],
        front_and_back: [[Tile; W]; 2],
        sides: [Tile; D],
    ) {
        let [front, back] = front_and_back;
        self.row(
            [[x0, y1, z1], [x0, y0, z1], [x1, y0, z1], [x1, y1, z1]],
            front,
        );
        self.row(
            [[x1, y1, z1], [x1, y0, z1], [x1, y0, z0], [x1, y1, z0]],
            sides,
        );
        self.row(
            [[x1, y1, z0], [x1, y0, z0], [x0, y0, z0], [x0, y1, z0]],
            back,
        );
        self.row(
            [[x0, y1, z0], [x0, y0, z0], [x0, y0, z1], [x0, y1, z1]],
            sides,
        );
    }

    /// 20 triangles: a trunk under two tiers of leaves.
    const fn tree(&mut self, x: f32, z: f32, size: f32) {
        let r = 0.06 * size;
        self.walls(
            [x - r, 0.0, z - r],
            [x + r, 0.25 * size, z + r],
            [[Tile::Wood]; 2],
            [Tile::Wood],
        );
        self.cone([x, 0.2 * size, z], 0.32 * size, 0.55 * size);
        self.cone([x, 0.5 * size, z], 0.24 * size, 0.5 * size);
    }

    const fn cone(&mut self, [x, y, z]: [f32; 3], radius: f32, height: f32) {
        /// Unit hexagon, anticlockwise from above.
        const HEXAGON: [[f32; 2]; 6] = [
            [1.0, 0.0],
            [0.5, -0.866],
            [-0.5, -0.866],
            [-1.0, 0.0],
            [-0.5, 0.866],
            [0.5, 0.866],
        ];
        let mut i = 0;
        while i < 6 {
            let [ax, az] = HEXAGON[i];
            let [bx, bz] = HEXAGON[(i + 1) % 6];
            self.triangle(
                [
                    [x, y + height, z],
                    [x + ax * radius, y, z + az * radius],
                    [x + bx * radius, y, z + bz * radius],
                ],
                [[0.5, 0.0], [0.0, 1.0], [1.0, 1.0]],
                Tile::Leaves,
            );
            i += 1;
        }
    }
}

const fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

const fn cottage<const N: usize>() -> [[Vertex; 3]; N] {
    use Tile::*;

    const EMPTY: Vertex = Vertex {
        position: [0.0; 3],
        uv: [0.0; 2],
    };
    let mut mesh = Builder {
        triangles: [[EMPTY; 3]; N],
        len: 0,
    };

    // House.
    let (x, z, eaves, ridge) = (0.66, 0.44, 0.45, 0.9);
    mesh.walls(
        [-x, 0.0, -z],
        [x, eaves, z],
        [[Window, Door, Window], [Window, Brick, Window]],
        [Brick, Window],
    );
    // Gables, split in two like the walls below: a corner halfway along an
    // edge leaves cracks.
    let (left, right) = (
        [[1.0, 0.0], [0.0, 1.0], [1.0, 1.0]],
        [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0]],
    );
    let (peak, middle) = ([x, ridge, 0.0], [x, eaves, 0.0]);
    mesh.triangle([peak, [x, eaves, z], middle], left, Brick);
    mesh.triangle([peak, middle, [x, eaves, -z]], right, Brick);
    let (peak, middle) = ([-x, ridge, 0.0], [-x, eaves, 0.0]);
    mesh.triangle([peak, [-x, eaves, -z], middle], left, Brick);
    mesh.triangle([peak, middle, [-x, eaves, z]], right, Brick);

    // Roof, overhanging the walls. The same slopes facing down hide its inside.
    let (rx, rz, ry) = (0.78, 0.56, 0.35);
    let top = ridge + 0.03;
    let (left, right) = ([-rx, top, 0.0], [rx, top, 0.0]);
    let (front_left, front_right) = ([-rx, ry, rz], [rx, ry, rz]);
    let (back_left, back_right) = ([-rx, ry, -rz], [rx, ry, -rz]);
    mesh.row([left, front_left, front_right, right], [Roof; 3]);
    mesh.row([right, back_right, back_left, left], [Roof; 3]);
    mesh.quad([right, front_right, front_left, left], Wood);
    mesh.quad([left, back_left, back_right, right], Wood);

    // Chimney.
    let (c0, c1) = ([0.3, 0.6, -0.3], [0.48, 1.12, -0.12]);
    mesh.walls(c0, c1, [[Brick]; 2], [Brick]);
    mesh.quad(
        [
            [c0[0], c1[1], c0[2]],
            [c0[0], c1[1], c1[2]],
            [c1[0], c1[1], c1[2]],
            [c1[0], c1[1], c0[2]],
        ],
        Wood,
    );

    mesh.tree(-0.85, 0.8, 0.9);
    mesh.tree(0.9, -0.85, 1.2);
    mesh.tree(-0.75, -0.85, 1.0);

    // Ground: a square slab, 1.2 either side of the origin. Last, so the depth
    // test can skip what the rest covers.
    let mut i = 0;
    while i < 4 {
        let z0 = -1.2 + 0.6 * i as f32;
        let z1 = z0 + 0.6;
        mesh.row(
            [
                [-1.2, 0.0, z0],
                [-1.2, 0.0, z1],
                [1.2, 0.0, z1],
                [1.2, 0.0, z0],
            ],
            [Grass; 4],
        );
        i += 1;
    }
    mesh.walls(
        [-1.2, -0.3, -1.2],
        [1.2, 0.0, 1.2],
        [[Soil; 4]; 2],
        [Soil; 4],
    );

    assert!(mesh.len == N, "MESH has the wrong length");
    mesh.triangles
}
