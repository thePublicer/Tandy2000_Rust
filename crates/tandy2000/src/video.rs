//! Video, ported from `rtl/tandy2k_video.sv`: CRT9007 VPAC, two CRT9212 row
//! buffers, CRT9021 VAC, character RAM, the Hi-Res graphics board and its
//! palette. It runs one character at a time; the CPU only sees it change at
//! the end of a line, so [`Video::run`] works a line at a time and
//! [`Video::sync`] catches up before a register or memory changes.

/// Size of the CRT9212 row buffers.
const MAX_ROW: usize = 135;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Monitor {
    /// CM-1 on the Hi-Res board.
    #[default]
    Color,
    Green,
    Amber,
    /// VM-1, on the main board's monochrome connector.
    Vm1,
}

/// Screen timing from R00h-R0Bh.
#[derive(Clone, Copy)]
struct Timing {
    chars: u8,
    vis_chars: u8,
    vs_start: u16,
    last_row: u8,
    last_sl: u8,
    vis_lines: u16,
    lines: u16,
    /// Fields half a line apart.
    interlace: bool,
    /// Even scan lines in the even field, odd ones in the odd field.
    half_rows: bool,
}

const TIMING_RESET: Timing = Timing {
    chars: 106,
    vis_chars: 80,
    vs_start: 408,
    last_row: 24,
    last_sl: 15,
    vis_lines: 400,
    lines: 440,
    interlace: false,
    half_rows: false,
};

pub struct Video {
    pub monitor: Monitor,
    /// The Hi-Res graphics board is fitted.
    pub board: bool,
    /// Address Control.
    vram_base: u32,
    clkspd: bool,
    clkcnt: bool,
    vidouts: bool,
    pal: [u8; 8],
    /// Plane in the CPU's window (3 = none), and 01A0h D5:D4.
    bank: usize,
    gfx: bool,
    gfx_on: bool,
    regs: [u8; 27],
    started: bool,
    pub irq: bool,
    frame_tmr: bool,
    odd_field: bool,
    tim: Timing,
    nxt: Timing,
    pub char_ram: Box<[u8; 4096]>,
    pub planes: [Box<[u8]>; 3],
    rows: [[u16; MAX_ROW + 1]; 2],
    /// 0 = normal, 1 = double width, 2/3 = top/bottom of double height.
    attr: [u8; 2],
    read_sel: usize,
    link_next: u16,
    // Raster position, and the time the next character begins.
    ch: u8,
    line: u16,
    row: u8,
    sl: u8,
    scroll: u8,
    blank_mode: bool,
    page_blank: bool,
    frame_cnt: u8,
    hires_line: u16,
    at: u64,
    line_end_at: u64,
    /// Palette index to pixel, for the selected monitor.
    rgb: [u32; 16],
    /// The picture, `width` x `height`, complete when `frames` counts up.
    pub fb: Vec<u32>,
    pub width: usize,
    pub height: usize,
    /// Counts at the start of vertical sync.
    pub frames: u64,
}

impl Video {
    pub fn new(board: bool, monitor: Monitor) -> Video {
        let mut regs = [0; 27];
        // Normal timing until programmed, so that there is a picture. No
        // sequential breaks.
        for (r, v) in [(0, 106), (1, 79), (2, 16), (3, 8), (4, 8), (5, 33)] {
            regs[r] = v;
        }
        for (r, v) in [(7, 24), (8, 0x2F), (9, 0xB8), (16, 0xFF), (18, 0xFF)] {
            regs[r] = v;
        }
        let mut v = Video {
            monitor,
            board,
            vram_base: 0,
            clkspd: false,
            clkcnt: true,
            vidouts: false,
            pal: [0; 8],
            bank: 0,
            gfx: false,
            gfx_on: false,
            regs,
            started: false,
            irq: false,
            frame_tmr: false,
            odd_field: false,
            tim: TIMING_RESET,
            nxt: TIMING_RESET,
            char_ram: Box::new([0; 4096]),
            planes: [(); 3].map(|_| vec![0; 0x8000].into()),
            rows: [[0; MAX_ROW + 1]; 2],
            attr: [0; 2],
            read_sel: 0,
            link_next: 0,
            ch: 0,
            line: 0,
            row: 0,
            sl: 0,
            scroll: 0,
            blank_mode: false,
            page_blank: false,
            frame_cnt: 0,
            hires_line: 0,
            at: 0,
            line_end_at: 0,
            rgb: [0; 16],
            fb: Vec::new(),
            width: 0,
            height: 0,
            frames: 0,
        };
        v.set_monitor(monitor);
        v.size_picture();
        v.plan();
        v
    }

    /// Reset by the machine at time `now`. Memory keeps its contents.
    pub fn reset(&mut self, now: u64) {
        let old = std::mem::replace(self, Video::new(self.board, self.monitor));
        self.char_ram = old.char_ram;
        self.planes = old.planes;
        self.rows = old.rows;
        self.frames = old.frames;
        self.at = now;
        self.plan();
    }

    pub fn set_monitor(&mut self, m: Monitor) {
        self.monitor = m;
        for raw in 0..16u32 {
            let rgb = |r: u32, g: u32, b: u32| r << 16 | g << 8 | b;
            // (77 R + 150 G + 29 B) / 256
            let y = [
                0, 19, 99, 118, 51, 70, 150, 170, 0, 104, 184, 203, 136, 155, 235, 255,
            ][raw as usize];
            self.rgb[raw as usize] = match m {
                Monitor::Green | Monitor::Vm1 => rgb((y >> 4) + (y >> 6), y, (y >> 3) + (y >> 5)),
                Monitor::Amber => rgb(y, (y >> 1) + (y >> 3) + (y >> 4), y >> 4),
                // Technical Reference 9.3.3: intensity alone is black.
                Monitor::Color if raw == 8 => 0,
                Monitor::Color => {
                    let c = |bit: u32| ((raw >> bit & 1) << 1 | raw >> 3) * 0x55;
                    rgb(c(2), c(1), c(0))
                }
            };
        }
    }

    fn show_gfx(&self) -> bool {
        self.gfx && !(self.monitor == Monitor::Vm1 && self.vidouts)
    }

    fn dots(&self) -> u8 {
        if self.clkcnt {
            8
        } else {
            10
        }
    }

    /// Time units per character: 22.4 or 28 MHz dots.
    fn char_time(&self) -> u64 {
        let d = self.dots() as u64;
        if self.clkspd {
            d * 2
        } else {
            d * 5 / 2
        }
    }

    fn plan(&mut self) {
        let left = (self.tim.chars.saturating_sub(self.ch)).max(1) as u64;
        self.line_end_at = self.at + left * self.char_time();
    }

    fn in_vretrace(&self) -> bool {
        self.line >= self.tim.vis_lines
    }

    // ---- CPU side. The caller syncs before anything that changes. ----

    pub fn read_reg(&mut self, r: u8) -> u8 {
        let v = match r {
            0x38 => self.regs[24],
            0x39 => self.regs[25],
            0x3A => {
                (self.irq as u8) << 7
                    | (self.in_vretrace() as u8) << 6
                    | (self.odd_field as u8) << 2
                    | self.frame_tmr as u8
            }
            0x3B | 0x3C => 0,
            r => *self.regs.get(r as usize).unwrap_or(&0xFF),
        };
        self.strobe(r);
        if r == 0x3A {
            self.irq = false;
        }
        v
    }

    pub fn write_reg(&mut self, r: u8, v: u8) {
        if let Some(x) = self.regs.get_mut(r as usize) {
            *x = v;
        }
        self.strobe(r);
    }

    /// Start and software reset work on a read as well as on a write.
    fn strobe(&mut self, r: u8) {
        if r == 0x15 {
            self.started = true;
        } else if r == 0x16 {
            self.started = false;
            self.irq = false;
            self.frame_tmr = false;
        }
    }

    pub fn write_addr_ctrl(&mut self, v: u8) {
        self.vram_base = (v as u32 & 0x1F) << 14;
        self.clkspd = v & 0x20 != 0;
        self.clkcnt = v & 0x40 != 0;
        self.vidouts = v & 0x80 != 0;
        self.plan();
    }

    pub fn write_palette(&mut self, i: u8, v: u8) {
        self.pal[i as usize & 7] = v & 0xF;
    }

    pub fn write_plane_select(&mut self, v: u8) {
        if self.board {
            self.bank = match v & 7 {
                1 => 0,
                2 => 1,
                4 => 2,
                _ => 3,
            };
            self.gfx_on = v & 0x10 != 0;
            self.gfx = v & 0x20 != 0;
        }
    }

    /// Hi-Res board status: installed, 3 planes. FFh without the board.
    pub fn status(&self) -> u8 {
        if self.board {
            0x02
        } else {
            0xFF
        }
    }

    pub fn window(&mut self) -> Option<&mut [u8]> {
        self.planes.get_mut(self.bank).map(|p| &mut p[..])
    }

    // ---- Raster ----

    /// Finish the lines that end by `now`. Returns the words fetched from
    /// `ram` (the CPU is off the bus meanwhile).
    #[inline]
    pub fn run(&mut self, now: u64, ram: &[u8]) -> u32 {
        if now < self.line_end_at {
            0
        } else {
            self.sync(now, ram)
        }
    }

    /// Catch up with `now`.
    pub fn sync(&mut self, now: u64, ram: &[u8]) -> u32 {
        let mut words = 0;
        loop {
            let next = self.at + self.char_time();
            if next > now {
                break;
            }
            self.at = next;
            words += self.character(ram);
        }
        words
    }

    fn character(&mut self, ram: &[u8]) -> u32 {
        if self.ch < self.tim.vis_chars && self.line < self.tim.vis_lines {
            self.draw();
        }
        let line_end = self.ch >= self.tim.chars - 1;
        let next = if line_end { 0 } else { self.ch + 1 };
        let half = self.tim.interlace && self.odd_field;
        let field_lines = self.tim.lines + (half && self.in_vretrace()) as u16;
        let frame_end = self.line >= field_lines - 1;
        if if half {
            next == self.tim.chars / 2 && self.line == self.tim.vs_start
        } else {
            line_end && !frame_end && self.line + 1 == self.tim.vs_start
        } {
            self.frames += 1;
        }
        self.ch = next;
        if line_end {
            let words = self.end_of_line(frame_end, field_lines, ram);
            self.plan();
            words
        } else {
            0
        }
    }

    /// The timing in the registers, unless it leaves no room for blanking
    /// or sync, or has rows longer than the row buffers.
    fn reg_timing(&self) -> Option<Timing> {
        let r = |i: usize| self.regs[i] as u16;
        let lines = (r(8) & 0xE0) << 3 | r(9);
        let half = r(11) >> 4 & 3 == 3;
        let row_max = if half {
            (r(8) & 0x1F) >> 1
        } else {
            r(8) & 0x1F
        };
        let vis = (r(7) + 1) * (row_max + 1);
        (r(1) < MAX_ROW as u16
            && r(1) + 4 < r(0)
            && vis + 4 <= lines
            && r(3) != 0
            && r(4) != 0
            && r(5) > 1
            && vis + r(5) <= lines + 1)
            .then(|| Timing {
                chars: self.regs[0],
                vis_chars: self.regs[1] + 1,
                vs_start: lines + 1 - r(5),
                last_row: self.regs[7],
                last_sl: self.regs[8] & 0x1F | half as u8,
                vis_lines: vis,
                lines,
                interlace: r(11) & 0x20 != 0,
                half_rows: half,
            })
    }

    fn size_picture(&mut self) {
        let w = self.tim.vis_chars as usize * self.dots() as usize;
        let h = (self.tim.vis_lines as usize) << self.tim.interlace as u32;
        if (w, h) != (self.width, self.height) {
            (self.width, self.height) = (w, h);
            self.fb = vec![0; w * h];
        }
    }

    fn end_of_line(&mut self, frame_end: bool, field_lines: u16, ram: &[u8]) -> u32 {
        let r = self.regs;
        let tim = self.tim;
        let fetch = self.started && !self.show_gfx() && r[10] & 0x80 == 0;
        let row_lines = tim.last_sl as u16 + 1;

        // The Hi-Res board counts 16-dot words outside a blank.
        if frame_end {
            self.hires_line = 0;
        } else if self.line < tim.vis_lines && !self.page_blank {
            self.hires_line = self
                .hires_line
                .wrapping_add((tim.vis_chars as u16 + 1) & !1)
                & 0x7FFF;
        }

        // What the next data row would start with.
        let next_tim = if frame_end { self.nxt } else { tim };
        let next_row = if frame_end {
            0
        } else {
            self.row.wrapping_add(1)
        };
        // Smooth scroll: row R11h starts at scan line R17h[6:1], and row
        // R12h shows only the lines that made room for.
        let start = !self.blank_mode && next_row == r[17] && r[23] >> 1 & 0x3F <= next_tim.last_sl;
        let ofs = r[23] >> 1 & if next_tim.half_rows { 0x1E } else { 0x1F };
        let next_sl = if start { ofs } else { 0 } | (next_tim.half_rows && self.odd_field) as u8;
        let next_scroll = match (start, frame_end) {
            (true, _) => ofs,
            (false, true) => 0,
            _ => self.scroll,
        };
        // Page blank: from row R11h up to, not including, row R12h.
        let next_blank =
            self.blank_mode && next_row != r[18] && (self.page_blank || next_row == r[17]);

        if frame_end {
            self.tim = self.nxt;
            self.line = 0;
            self.row = 0;
            self.page_blank = next_blank;
            self.sl = next_sl;
            self.scroll = next_scroll;
            self.frame_cnt = self.frame_cnt.wrapping_add(1) & 31;
            self.read_sel ^= 1;
            self.frame_tmr = false;
            self.size_picture();
            return if fetch { self.fetch_row(1, ram) } else { 0 };
        }

        let line = self.line;
        self.line += 1;
        if line == tim.vis_lines - 1 {
            self.odd_field = !self.odd_field;
            self.irq |= r[26] & 0x40 != 0;
        }
        let mut words = 0;
        // Two lines before the end of the frame: take over the registers
        // and read row 0.
        if line == field_lines - 3 {
            self.blank_mode = r[11] & 0x40 != 0;
            if self.started {
                if let Some(t) = self.reg_timing() {
                    self.nxt = t;
                }
            }
            if fetch {
                words = self.fetch_row(0, ram);
            }
        }
        if line < tim.vis_lines - 1 {
            let last = if self.scroll != 0 && self.row == r[18] {
                self.scroll - 1
            } else {
                tim.last_sl
            };
            if self.sl >> 1 == last >> 1 && (tim.half_rows || self.sl & 1 == last & 1) {
                self.sl = next_sl;
                self.scroll = next_scroll;
                self.page_blank = next_blank;
                self.read_sel ^= 1;
                // The last data row is read here, two rows before retrace.
                let two = if tim.half_rows {
                    row_lines
                } else {
                    row_lines * 2
                };
                if line + 1 + two >= tim.vis_lines && !self.frame_tmr {
                    self.frame_tmr = true;
                    self.irq |= r[26] & 1 != 0;
                }
                // Smooth scroll shows parts of two rows: read one more.
                if fetch && self.row as u16 + 2 <= tim.last_row as u16 + (next_scroll != 0) as u16 {
                    words = self.fetch_row(self.row + 2, ram);
                }
                self.row = self.row.wrapping_add(1);
            } else {
                self.sl = (self.sl + 1 + tim.half_rows as u8) & 31;
            }
        }
        words
    }

    /// Read a data row into the row buffer that is not on the screen.
    fn fetch_row(&mut self, row: u8, ram: &[u8]) -> u32 {
        let r = self.regs;
        let base = self.vram_base;
        let word = |a: u16| -> u16 {
            // 16K words from the Address Control base.
            let a = ((base + (a as u32 & 0x3FFF)) * 2) as usize;
            match ram.get(a..a + 2) {
                Some(b) => u16::from_le_bytes([b[0], b[1]]),
                None => 0xFFFF,
            }
        };
        let addr = |hi: u8, lo: u8| (hi as u16 & 0x3F) << 8 | lo as u16;
        let table = addr(r[13], r[12]);
        let (row_table, linked) = (r[13] & 0x80 != 0, r[13] & 0x40 != 0);
        let break1 = row >= r[16];
        let break2 = row >= r[18] && !row_table;
        let mut words = 0;
        let vis = self.nxt.vis_chars as u16;
        let chars = |attr: u8| if attr != 0 { vis.div_ceil(2) } else { vis };
        let (start, attr) = if row_table && !break1 {
            let entry = match (linked, row) {
                (false, _) => table.wrapping_add(row as u16 * 2),
                (true, 0) => table,
                _ => self.link_next,
            };
            let (lo, hi) = (word(entry), word(entry.wrapping_add(1)));
            words += 2;
            self.link_next = addr(hi as u8, lo as u8);
            // Linked list: the entry points to the next row's, and this
            // row's characters follow it.
            let start = if linked {
                entry.wrapping_add(2)
            } else {
                self.link_next
            };
            (start, hi as u8 >> 6)
        } else {
            let (start, n, bits) = if break2 && (!break1 || r[18] >= r[16]) {
                (addr(r[20], r[19]), row - r[18], r[20] >> 6)
            } else if break1 {
                (addr(r[15], r[14]), row - r[16], r[15] >> 6)
            } else {
                (table, row, 0)
            };
            // 10 = even rows are top halves, 11 = odd rows are.
            let attr = if bits & 2 != 0 {
                2 | (row ^ bits) & 1
            } else {
                bits
            };
            (start.wrapping_add(n as u16 * chars(attr)), attr)
        };
        let buf = self.read_sel ^ 1;
        self.attr[buf] = attr;
        let n = chars(attr);
        for i in 0..n {
            self.rows[buf][i as usize] = word(start.wrapping_add(i));
        }
        words + n as u32
    }

    /// Standard CRT9021 display modes (data sheet tables 2-4). Returns 10
    /// dots, the first one in bit 9.
    fn mode_dots(d: u8, mode: u8, sl: u8) -> u16 {
        let bit = |n: u8| d >> n & 1 != 0;
        match mode {
            // Wide graphics: 2 x 4 blocks.
            0 => {
                let n = (sl / 3).min(3);
                (if bit(7 - n) { 0x3C0 } else { 0 }) | if bit(3 - n) { 0x3F } else { 0 }
            }
            // Thin graphics: line segments.
            2 => {
                let mut v = 0;
                if sl == 0 && bit(4) || sl == 11 && bit(5) {
                    v = 0x3FF;
                }
                if sl == 5 && bit(2) {
                    v |= 0x3E0;
                }
                if sl == 5 && bit(3) {
                    v |= 0x3F;
                }
                if bit(7) {
                    v |= 0x200;
                }
                if bit(if sl <= 5 { 0 } else { 1 }) {
                    v |= 0x20;
                }
                if bit(6) {
                    v |= 3;
                }
                v
            }
            // Characters: the backfill repeats the first dot.
            _ => (d as u16) << 2 | if bit(7) { 3 } else { 0 },
        }
    }

    fn draw(&mut self) {
        let dots = self.dots() as usize;
        let y = if self.tim.interlace {
            self.line as usize * 2 + self.odd_field as usize
        } else {
            self.line as usize
        };
        let at = y * self.width + self.ch as usize * dots;
        if (self.ch as usize + 1) * dots > self.width || at + dots > self.fb.len() {
            return;
        }
        let vm1 = self.monitor == Monitor::Vm1;
        let show_gfx = self.show_gfx();
        if self.page_blank || !show_gfx && !self.started || !self.board && !self.vidouts {
            self.fb[at..at + dots].fill(0);
            return;
        }
        if show_gfx {
            let a = (self.hires_line as usize + self.ch as usize) & 0x7FFF;
            let mut p = [0; 3];
            if self.gfx_on {
                p = [0, 1, 2].map(|i| self.planes[i][a]);
            }
            let color = |i: usize| {
                let raw = if vm1 { i as u8 & 1 } else { self.pal[i] };
                self.rgb[if vm1 { raw as usize * 7 } else { raw as usize }]
            };
            for (n, px) in self.fb[at..at + dots].iter_mut().enumerate() {
                let bit = |v: u8| {
                    if n < 8 {
                        (v >> (7 - n) & 1) as usize
                    } else {
                        0
                    }
                };
                *px = color(bit(p[2]) << 2 | bit(p[1]) << 1 | bit(p[0]));
            }
            return;
        }

        let attr = self.attr[self.read_sel];
        let wide = attr != 0;
        let col = if wide { self.ch >> 1 } else { self.ch };
        let cell = self.rows[self.read_sel][col as usize];
        let sl = match attr {
            2 => self.sl >> 1,
            3 => ((self.tim.last_sl + 1) >> 1) + (self.sl >> 1),
            _ => self.sl,
        };
        let glyph = self.char_ram[(cell as usize & 0xFF) << 4 | sl as usize & 15];
        let a = (cell >> 8) as u8;
        let mut bits = Self::mode_dots(glyph, a >> 3 & 3, sl & 15);
        if wide {
            // Each dot is sent twice.
            if self.ch & 1 != 0 {
                bits <<= if self.clkcnt { 4 } else { 5 };
            }
            bits = (0..5).fold(0, |v, i| (v << 2) | (((bits >> (9 - i)) & 1) * 3));
        }
        let on = |b: u8| a & b != 0;
        let cursor = col == self.regs[25]
            && (self.row == self.regs[24]
                || self.regs[11] & 1 == 0
                    && attr == 3
                    && self.row != 0
                    && self.row - 1 == self.regs[24]);
        // Cursor: BKC = 1 reverse block, 0 underline; BLC = 1 steady.
        let (steady, block) = (on(0x01), on(0x02));
        let cursor_on = cursor && (steady || self.frame_cnt & 8 == 0);
        let underline_row = sl == 11;
        let cursor_ul = cursor && !block && underline_row;
        // CRT9021 table 1.
        if a >> 3 & 3 == 3 && underline_row && !cursor_ul {
            bits = 0x3FF;
        }
        if on(0x04) || on(0x20) && self.frame_cnt >> 3 == 3 && !(cursor && !steady) {
            bits = 0;
        }
        if cursor_ul && cursor_on {
            bits = 0x3FF;
        }
        if on(0x80) != (cursor_on && block) {
            bits ^= 0x3FF;
        }
        let intense = on(0x40);
        let pens = [0, 1].map(|fg: usize| {
            self.rgb[if self.board && !vm1 {
                self.pal[4 | (intense as usize) << 1 | fg] as usize
            } else {
                fg * if intense { 15 } else { 7 }
            }]
        });
        for (n, px) in self.fb[at..at + dots].iter_mut().enumerate() {
            *px = pens[(bits >> (9 - n) & 1) as usize];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_rate_and_retrace_interrupt() {
        let mut v = Video::new(true, Monitor::Color);
        v.write_reg(0x1A, 0x40);
        let frame = 106 * 440 * 20;
        v.run(400 * 106 * 20 - 1, &[]);
        assert!(!v.irq);
        v.run(400 * 106 * 20, &[]);
        assert_eq!(v.read_reg(0x3A), 0xC5);
        assert_eq!(v.read_reg(0x3A), 0x45);
        v.run(frame * 10, &[]);
        assert_eq!(v.frames, 10);
    }

    #[test]
    fn text_row_from_memory() {
        let mut v = Video::new(true, Monitor::Color);
        let mut ram = vec![0; 0x20000];
        for i in 0..80 {
            ram[i * 2] = 1;
            ram[i * 2 + 1] = 0x08;
        }
        v.char_ram[1 << 4] = 0xF0;
        v.write_palette(5, 7);
        v.write_addr_ctrl(0x40);
        v.write_reg(0x15, 0);
        v.regs[24] = 99;
        let frame = 106 * 440 * 20;
        let mut words = 0;
        for l in 0..440 * 2 {
            words += v.run(l * 106 * 20, &ram);
        }
        v.run(frame * 2, &ram);
        assert!(words >= 26 * 80);
        assert_eq!(
            v.fb[..8],
            [0xAAAAAA, 0xAAAAAA, 0xAAAAAA, 0xAAAAAA, 0, 0, 0, 0]
        );
    }
}
