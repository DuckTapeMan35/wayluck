use super::struts::Strut;

#[derive(Debug, PartialEq)]
pub enum Heard {
    Strut(u32, Option<Strut>),
}

#[derive(Clone, Copy, Debug)]
pub struct Known {
    pub root: u32,
    pub strut: u32,
    pub strut_partial: u32,
    pub security: Option<u8>,
    pub shm: Option<u8>,
}

const GET_GEOMETRY: u8 = 14;
const CHANGE_PROPERTY: u8 = 18;
const DELETE_PROPERTY: u8 = 19;
const GET_IMAGE: u8 = 73;
/// MIT-SHM's GetImage, into shared memory.
const SHM_GET_IMAGE: u8 = 4;
/// Who may connect: a program let in by the door mustn't let others in.
const CHANGE_HOSTS: u8 = 109;
const SET_ACCESS_CONTROL: u8 = 111;
/// SECURITY's request minting a cookie (one more way in).
const GENERATE_AUTHORIZATION: u8 = 1;

pub struct Requests {
    known: Known,
    little: bool,
    pending: Vec<u8>,
    skip: usize,
    dropping: bool,
}

enum Fate {
    Pass,
    Read,
    Refuse,
    Image,
}

impl Requests {
    pub fn new(known: Known, little: bool) -> Self {
        Self {
            known,
            little,
            pending: Vec::new(),
            skip: 0,
            dropping: false,
        }
    }

    pub fn pass(
        &mut self,
        mut bytes: &[u8],
        out: &mut Vec<u8>,
        stand_in: &mut impl FnMut() -> Option<u32>,
    ) -> Vec<Heard> {
        let mut heard = Vec::new();
        loop {
            let skipped = self.skip.min(bytes.len());
            if !self.dropping {
                out.extend_from_slice(&bytes[..skipped]);
            }
            self.skip -= skipped;
            bytes = &bytes[skipped..];
            if self.skip > 0 {
                break;
            }
            self.pending.extend_from_slice(bytes);
            bytes = &[];
            let Some((length, fate)) = self.next() else {
                break;
            };
            let have = self.pending.len().min(length);
            match fate {
                Fate::Read | Fate::Image if have < length => break,
                Fate::Image => {
                    let mut request: Vec<u8> = self.pending.drain(..length).collect();
                    if self.reads_root(&request) {
                        match stand_in() {
                            Some(drawable) => self.put_u32(&mut request, 4, drawable),
                            None => request = self.failing(),
                        }
                    }
                    out.extend(request);
                }
                Fate::Read => {
                    let request: Vec<u8> = self.pending.drain(..length).collect();
                    heard.extend(self.read(&request));
                    out.extend(request);
                }
                Fate::Pass => {
                    out.extend(self.pending.drain(..have));
                    (self.skip, self.dropping) = (length - have, false);
                }
                Fate::Refuse => {
                    self.pending.drain(..have);
                    (self.skip, self.dropping) = (length - have, true);
                    out.extend(self.failing());
                }
            }
        }
        heard
    }

    fn next(&self) -> Option<(usize, Fate)> {
        let (p, little) = (&self.pending, self.little);
        if p.len() < 4 {
            return None;
        }
        // In 4-byte units; 0: a big request's, after it.
        let length = match u16_at(p, 2, little) {
            0 if p.len() < 8 => return None,
            0 => u32_at(p, 4, little) as usize * 4,
            units => units as usize * 4,
        };
        let (major, minor) = (p[0], p[1]);
        let fate = match major {
            CHANGE_PROPERTY | DELETE_PROPERTY => Fate::Read,
            CHANGE_HOSTS | SET_ACCESS_CONTROL => Fate::Refuse,
            m if Some(m) == self.known.security && minor == GENERATE_AUTHORIZATION => Fate::Refuse,
            GET_IMAGE => Fate::Image,
            m if Some(m) == self.known.shm && minor == SHM_GET_IMAGE => Fate::Image,
            _ => Fate::Pass,
        };
        // A broken one (shorter than its header): nothing more's read.
        Some((length.max(4), fate))
    }

    fn failing(&self) -> Vec<u8> {
        let mut request = vec![GET_GEOMETRY, 0];
        if self.little {
            request.extend(2u16.to_le_bytes());
        } else {
            request.extend(2u16.to_be_bytes());
        }
        request.extend([0; 4]);
        request
    }

    fn reads_root(&self, r: &[u8]) -> bool {
        r.len() >= 16 && u32_at(r, 4, self.little) == self.known.root
    }

    fn put_u32(&self, r: &mut [u8], at: usize, value: u32) {
        let bytes = if self.little {
            value.to_le_bytes()
        } else {
            value.to_be_bytes()
        };
        r[at..at + 4].copy_from_slice(&bytes);
    }

    fn read(&self, r: &[u8]) -> Option<Heard> {
        let little = self.little;
        let k = self.known;
        let is_strut = |atom: u32| atom == k.strut || atom == k.strut_partial;
        match r[0] {
            // mode, window, property, type, format, its length (in
            // format's units), its data.
            CHANGE_PROPERTY if r.len() >= 24 => {
                let (window, property) = (u32_at(r, 4, little), u32_at(r, 8, little));
                if !is_strut(property) {
                    return None;
                }
                let replace = r[1] == 0;
                let (format, count) = (r[16], u32_at(r, 20, little) as usize);
                if !replace || format != 32 {
                    return None;
                }
                let values: Vec<u32> = (0..count)
                    .map(|i| 24 + i * 4)
                    .take_while(|at| at + 4 <= r.len())
                    .map(|at| u32_at(r, at, little))
                    .collect();
                Some(Heard::Strut(window, Strut::from_property(&values)))
            }
            DELETE_PROPERTY if r.len() >= 12 => {
                let (window, property) = (u32_at(r, 4, little), u32_at(r, 8, little));
                is_strut(property).then_some(Heard::Strut(window, None))
            }
            _ => None,
        }
    }
}

pub fn u16_at(bytes: &[u8], at: usize, little: bool) -> u16 {
    let b = [bytes[at], bytes[at + 1]];
    if little {
        u16::from_le_bytes(b)
    } else {
        u16::from_be_bytes(b)
    }
}

fn u32_at(bytes: &[u8], at: usize, little: bool) -> u32 {
    let b = [bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]];
    if little {
        u32::from_le_bytes(b)
    } else {
        u32::from_be_bytes(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KNOWN: Known = Known {
        root: 400,
        strut: 300,
        strut_partial: 301,
        security: Some(140),
        shm: Some(130),
    };

    /// What stands in for the root.
    const STAND_IN: u32 = 500;

    /// NoOperation, 3 units long.
    const NOTHING: [u8; 12] = [127, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0];

    fn strut() -> Vec<u8> {
        let values = [0, 0, 30, 0, 0, 0, 0, 0, 0, 1919, 0, 0];
        let mut r = vec![18, 0, (6 + values.len()) as u8, 0];
        for word in [7, 301, 6] {
            r.extend(u32::to_le_bytes(word));
        }
        r.extend([32, 0, 0, 0]);
        r.extend(u32::to_le_bytes(values.len() as u32));
        for v in values {
            r.extend(u32::to_le_bytes(v));
        }
        r
    }

    fn unstrut() -> Vec<u8> {
        let mut r = vec![19, 0, 3, 0];
        r.extend(u32::to_le_bytes(7));
        r.extend(u32::to_le_bytes(301));
        r
    }

    /// SetAccessControl: disable (a request with no more to it).
    const OPEN_UP: [u8; 4] = [111, 0, 1, 0];

    fn mint() -> Vec<u8> {
        let mut r = vec![140, 1, 5, 0];
        r.extend([0; 16]);
        r
    }

    fn image(drawable: u32) -> Vec<u8> {
        let mut r = vec![73, 2, 5, 0];
        r.extend(u32::to_le_bytes(drawable));
        r.extend([0, 0, 0, 0, 0x80, 0x07, 0x38, 0x04]);
        r.extend(u32::to_le_bytes(u32::MAX));
        r
    }

    fn shm_image(drawable: u32) -> Vec<u8> {
        let mut r = vec![130, 4, 8, 0];
        r.extend(u32::to_le_bytes(drawable));
        r.extend([0, 0, 0, 0, 0x80, 0x07, 0x38, 0x04]);
        r.extend(u32::to_le_bytes(u32::MAX));
        r.extend([2, 0, 0, 0]);
        r.extend(u32::to_le_bytes(9));
        r.extend(u32::to_le_bytes(0));
        r
    }

    /// What's put in place of a request turned down.
    const FAILING: [u8; 8] = [14, 0, 2, 0, 0, 0, 0, 0];

    fn stream() -> Vec<u8> {
        [
            NOTHING.to_vec(),
            strut(),
            OPEN_UP.to_vec(),
            mint(),
            unstrut(),
            image(KNOWN.root),
            shm_image(KNOWN.root),
            image(7),
            NOTHING.to_vec(),
        ]
        .concat()
    }

    fn passed() -> Vec<u8> {
        [
            NOTHING.to_vec(),
            strut(),
            FAILING.to_vec(),
            FAILING.to_vec(),
            unstrut(),
            image(STAND_IN),
            shm_image(STAND_IN),
            image(7),
            NOTHING.to_vec(),
        ]
        .concat()
    }

    fn heard() -> Vec<Heard> {
        let strut = Strut::from_property(&[0, 0, 30, 0, 0, 0, 0, 0, 0, 1919, 0, 0]);
        vec![Heard::Strut(7, strut), Heard::Strut(7, None)]
    }

    #[test]
    fn struts_are_read_and_ways_in_turned_down() {
        let mut requests = Requests::new(KNOWN, true);
        let mut out = Vec::new();
        let heard = requests.pass(&stream(), &mut out, &mut || Some(STAND_IN));
        assert_eq!(heard, self::heard());
        assert_eq!(out, passed());
    }

    #[test]
    fn however_the_stream_comes_cut_up() {
        let stream = stream();
        for size in 1..stream.len() {
            let mut requests = Requests::new(KNOWN, true);
            let mut out = Vec::new();
            let heard: Vec<Heard> = stream
                .chunks(size)
                .flat_map(|c| requests.pass(c, &mut out, &mut || Some(STAND_IN)))
                .collect();
            assert_eq!(heard, self::heard(), "in pieces of {size}");
            assert_eq!(out, passed(), "in pieces of {size}");
        }
    }

    #[test]
    fn other_properties_tell_nothing() {
        let known = Known {
            root: 1,
            strut: 1,
            strut_partial: 2,
            security: None,
            shm: None,
        };
        let mut requests = Requests::new(known, true);
        let mut out = Vec::new();
        let stream = [NOTHING.to_vec(), strut()].concat();
        assert_eq!(requests.pass(&stream, &mut out, &mut || None), vec![]);
    }

    #[test]
    fn the_roots_pixels_fail_with_nothing_standing_in() {
        let mut requests = Requests::new(KNOWN, true);
        let mut out = Vec::new();
        let stream = [image(KNOWN.root), shm_image(KNOWN.root), image(7)].concat();
        requests.pass(&stream, &mut out, &mut || None);
        assert_eq!(out, [&FAILING[..], &FAILING, &image(7)].concat());
    }
}
