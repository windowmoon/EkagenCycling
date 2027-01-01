//! Reading FIT files into raw points.
//!
//! FIT is the binary format of Garmin devices and of the services around
//! them. A file is a header, a sequence of records and a checksum. Records
//! are either definitions, which say how the data messages that follow are
//! laid out, or data messages. Only two kinds of data message matter here:
//! `record`, which carries a position, and `course`, which carries the
//! name of a course. Everything else is skipped by its defined size.
//!
//! Both courses and recorded activities are read: either way the `record`
//! messages, in file order, are the line to ride.
//!
//! The layout and the numbers below were checked against the decoder and
//! the profile of Garmin's official FIT SDK (spec 4.1).

use ekagen_geo::LatLon;

use crate::RouteError;
use crate::parse::{RawPoint, RawRoute, RouteFormat};

/// The sizes a file header may have, without and with its own checksum.
const HEADER_SIZES: [usize; 2] = [12, 14];

/// Global message numbers.
const MESG_RECORD: u16 = 20;
const MESG_COURSE: u16 = 31;

/// Fields of the `record` message.
const RECORD_POSITION_LAT: u8 = 0;
const RECORD_POSITION_LONG: u8 = 1;
const RECORD_ALTITUDE: u8 = 2;
const RECORD_ENHANCED_ALTITUDE: u8 = 78;
/// Field of the `course` message.
const COURSE_NAME: u8 = 5;

/// Positions are in semicircles: 2^31 of them are 180 degrees.
const DEGREES_PER_SEMICIRCLE: f64 = 180.0 / 2_147_483_648.0;
/// Altitudes are stored as (metres + 500) × 5.
const ALTITUDE_SCALE: f64 = 5.0;
const ALTITUDE_OFFSET_M: f64 = 500.0;

/// Whether `bytes` begin like a FIT file.
pub(crate) fn is_fit(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && HEADER_SIZES.contains(&usize::from(bytes[0])) && &bytes[8..12] == b".FIT"
}

/// One field of a data message, as its definition gives it.
#[derive(Debug, Clone, Copy)]
struct Field {
    number: u8,
    size: usize,
}

/// The layout of the data messages of one local message type.
#[derive(Debug, Clone)]
struct Definition {
    big_endian: bool,
    global: u16,
    fields: Vec<Field>,
    /// The total size of the developer fields, which follow the others.
    developer_size: usize,
}

/// Parses the bytes of a FIT file.
pub(crate) fn parse_fit(bytes: &[u8]) -> Result<RawRoute, RouteError> {
    let mut route = RawRoute {
        format: RouteFormat::Fit,
        name: None,
        points: Vec::new(),
        elevation_from_terrain: false,
    };
    // A file may be several FIT files one after another.
    let mut start = 0;
    while start < bytes.len() {
        if !is_fit(&bytes[start..]) {
            // Whatever follows the last complete file is not ours to read.
            if start == 0 {
                return Err(fail("the file does not begin with a FIT header"));
            }
            break;
        }
        start = parse_one(bytes, start, &mut route)?;
    }
    if route.points.is_empty() {
        return Err(RouteError::NoPoints);
    }
    Ok(route)
}

fn fail(what: &str) -> RouteError {
    RouteError::Fit(what.to_owned())
}

/// Reads the FIT file that begins at `start` and returns where it ends.
fn parse_one(bytes: &[u8], start: usize, route: &mut RawRoute) -> Result<usize, RouteError> {
    let header_size = usize::from(bytes[start]);
    let data_size =
        u32::from_le_bytes(bytes[start + 4..start + 8].try_into().expect("four bytes")) as usize;
    let data_start = start + header_size;
    let data_end = data_start
        .checked_add(data_size)
        .filter(|end| {
            end.checked_add(2)
                .is_some_and(|with_crc| with_crc <= bytes.len())
        })
        .ok_or_else(|| fail("the file is cut short"))?;

    // The header's own checksum is optional: zero means it is not set.
    if header_size == 14 {
        let stored = u16::from_le_bytes([bytes[start + 12], bytes[start + 13]]);
        if stored != 0 && stored != crc(&bytes[start..start + 12]) {
            return Err(fail("the header checksum does not match"));
        }
    }
    let stored = u16::from_le_bytes([bytes[data_end], bytes[data_end + 1]]);
    if stored != crc(&bytes[start..data_end]) {
        return Err(fail("the checksum does not match; the file is damaged"));
    }

    let mut definitions: [Option<Definition>; 16] = Default::default();
    let mut at = data_start;
    // Takes `count` bytes of the data, or fails if they run out.
    let take = |at: &mut usize, count: usize| -> Result<&[u8], RouteError> {
        let end = at
            .checked_add(count)
            .filter(|end| *end <= data_end)
            .ok_or_else(|| fail("a record runs past the end of the data"))?;
        let slice = &bytes[*at..end];
        *at = end;
        Ok(slice)
    };
    while at < data_end {
        let header = take(&mut at, 1)?[0];
        if header & 0x80 != 0 {
            // Garmin's own SDK does not read these either.
            return Err(fail("compressed timestamp headers are not supported"));
        }
        let local = usize::from(header & 0x0F);
        if header & 0x40 != 0 {
            // A definition: reserved byte, architecture, global message
            // number, then the fields.
            let fixed = take(&mut at, 5)?;
            let big_endian = fixed[1] != 0;
            let global = if big_endian {
                u16::from_be_bytes([fixed[2], fixed[3]])
            } else {
                u16::from_le_bytes([fixed[2], fixed[3]])
            };
            let mut fields = Vec::with_capacity(usize::from(fixed[4]));
            for triple in take(&mut at, usize::from(fixed[4]) * 3)?.as_chunks::<3>().0 {
                fields.push(Field {
                    number: triple[0],
                    size: usize::from(triple[1]),
                });
            }
            let mut developer_size = 0;
            if header & 0x20 != 0 {
                let count = usize::from(take(&mut at, 1)?[0]);
                for triple in take(&mut at, count * 3)?.as_chunks::<3>().0 {
                    developer_size += usize::from(triple[1]);
                }
            }
            definitions[local] = Some(Definition {
                big_endian,
                global,
                fields,
                developer_size,
            });
            continue;
        }

        let definition = definitions[local]
            .as_ref()
            .ok_or_else(|| fail("a data message comes before its definition"))?;
        let mut latitude = None;
        let mut longitude = None;
        let mut altitude = None;
        let mut enhanced_altitude = None;
        for field in &definition.fields {
            let value = take(&mut at, field.size)?;
            match (definition.global, field.number) {
                (MESG_RECORD, RECORD_POSITION_LAT) => {
                    latitude = sint32(value, definition.big_endian);
                }
                (MESG_RECORD, RECORD_POSITION_LONG) => {
                    longitude = sint32(value, definition.big_endian);
                }
                (MESG_RECORD, RECORD_ALTITUDE) => {
                    altitude = uint(value, definition.big_endian);
                }
                (MESG_RECORD, RECORD_ENHANCED_ALTITUDE) => {
                    enhanced_altitude = uint(value, definition.big_endian);
                }
                (MESG_COURSE, COURSE_NAME) => {
                    let end = value
                        .iter()
                        .position(|&byte| byte == 0)
                        .unwrap_or(value.len());
                    let name = String::from_utf8_lossy(&value[..end]).trim().to_owned();
                    if !name.is_empty() && route.name.is_none() {
                        route.name = Some(name);
                    }
                }
                _ => {}
            }
        }
        take(&mut at, definition.developer_size)?;

        if definition.global == MESG_RECORD
            && let (Some(latitude), Some(longitude)) = (latitude, longitude)
            && let Ok(position) = LatLon::new(
                f64::from(latitude) * DEGREES_PER_SEMICIRCLE,
                f64::from(longitude) * DEGREES_PER_SEMICIRCLE,
            )
        {
            // The wider field wins where a device writes both.
            let elevation_m = enhanced_altitude
                .or(altitude)
                .map(|raw| f64::from(raw) / ALTITUDE_SCALE - ALTITUDE_OFFSET_M);
            route.points.push(RawPoint {
                position,
                elevation_m,
            });
        }
    }
    Ok(data_end + 2)
}

/// A signed 32-bit field, or `None` if it is not four bytes or holds the
/// value that stands for "no data".
fn sint32(value: &[u8], big_endian: bool) -> Option<i32> {
    let bytes: [u8; 4] = value.try_into().ok()?;
    let number = if big_endian {
        i32::from_be_bytes(bytes)
    } else {
        i32::from_le_bytes(bytes)
    };
    (number != i32::MAX).then_some(number)
}

/// An unsigned 16-bit or 32-bit field, or `None` if it is another size or
/// holds the value that stands for "no data" (all bits set).
fn uint(value: &[u8], big_endian: bool) -> Option<u32> {
    match *value {
        [a, b] => {
            let number = if big_endian {
                u16::from_be_bytes([a, b])
            } else {
                u16::from_le_bytes([a, b])
            };
            (number != u16::MAX).then_some(u32::from(number))
        }
        [a, b, c, d] => {
            let number = if big_endian {
                u32::from_be_bytes([a, b, c, d])
            } else {
                u32::from_le_bytes([a, b, c, d])
            };
            (number != u32::MAX).then_some(number)
        }
        _ => None,
    }
}

/// The FIT checksum of `bytes`.
pub(crate) fn crc(bytes: &[u8]) -> u16 {
    const TABLE: [u16; 16] = [
        0x0000, 0xCC01, 0xD801, 0x1400, 0xF001, 0x3C00, 0x2800, 0xE401, 0xA001, 0x6C00, 0x7800,
        0xB401, 0x5000, 0x9C01, 0x8801, 0x4400,
    ];
    let mut crc: u16 = 0;
    for &byte in bytes {
        // The lower four bits of the byte, then the upper four.
        for nibble in [byte & 0x0F, byte >> 4] {
            let mixed = TABLE[usize::from(crc & 0x0F)];
            crc = (crc >> 4) & 0x0FFF;
            crc = crc ^ mixed ^ TABLE[usize::from(nibble)];
        }
    }
    crc
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::crc;

    /// Builds FIT files for the tests.
    #[derive(Default)]
    pub struct FitBuilder {
        data: Vec<u8>,
    }

    impl FitBuilder {
        /// Defines local message type `local` as `global` with the given
        /// fields: (number, size, base type).
        pub fn define(
            mut self,
            local: u8,
            global: u16,
            big_endian: bool,
            fields: &[(u8, u8, u8)],
        ) -> Self {
            self.data.push(0x40 | local);
            self.data.push(0);
            self.data.push(u8::from(big_endian));
            self.data.extend(if big_endian {
                global.to_be_bytes()
            } else {
                global.to_le_bytes()
            });
            self.data.push(fields.len() as u8);
            for &(number, size, base) in fields {
                self.data.extend([number, size, base]);
            }
            self
        }

        /// Adds a data message of local type `local` with these bytes.
        pub fn data(mut self, local: u8, bytes: &[u8]) -> Self {
            self.data.push(local);
            self.data.extend(bytes);
            self
        }

        /// Adds bytes as they are.
        pub fn raw(mut self, bytes: &[u8]) -> Self {
            self.data.extend(bytes);
            self
        }

        /// The finished file, with a 14-byte header.
        pub fn build(self) -> Vec<u8> {
            let mut file = vec![14, 0x20];
            file.extend(2100u16.to_le_bytes());
            file.extend((self.data.len() as u32).to_le_bytes());
            file.extend(b".FIT");
            file.extend(crc(&file[..12]).to_le_bytes());
            file.extend(&self.data);
            file.extend(crc(&file).to_le_bytes());
            file
        }
    }

    /// A position in semicircles.
    pub fn semicircles(degrees: f64) -> i32 {
        (degrees * 2_147_483_648.0 / 180.0).round() as i32
    }

    /// An altitude as the 16-bit field stores it.
    pub fn altitude(metres: f64) -> u16 {
        ((metres + 500.0) * 5.0).round() as u16
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;

    /// `record` with latitude, longitude and altitude, little endian.
    const RECORD: [(u8, u8, u8); 3] = [(0, 4, 0x85), (1, 4, 0x85), (2, 2, 0x84)];

    fn record(lat: f64, lon: f64, alt: f64) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend(semicircles(lat).to_le_bytes());
        bytes.extend(semicircles(lon).to_le_bytes());
        bytes.extend(altitude(alt).to_le_bytes());
        bytes
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn the_checksum_matches_a_known_value() {
        // The CRC-16/ARC of "123456789", which is the algorithm FIT uses.
        assert_eq!(crc(b"123456789"), 0xBB3D);
        assert_eq!(crc(b""), 0);
    }

    #[test]
    fn reads_positions_altitudes_and_the_course_name() {
        let mut name = b"Test course".to_vec();
        name.resize(16, 0);
        let file = FitBuilder::default()
            .define(1, MESG_COURSE, false, &[(COURSE_NAME, 16, 0x07)])
            .data(1, &name)
            .define(0, MESG_RECORD, false, &RECORD)
            .data(0, &record(38.25, 140.5, 123.4))
            .data(0, &record(-33.5, -70.25, -12.0))
            .build();
        assert!(is_fit(&file));
        let route = parse_fit(&file).unwrap();
        assert_eq!(route.format, RouteFormat::Fit);
        assert_eq!(route.name.as_deref(), Some("Test course"));
        assert_eq!(route.points.len(), 2);
        let first = route.points[0];
        assert!(close(first.position.lat_deg(), 38.25) && close(first.position.lon_deg(), 140.5));
        assert!((first.elevation_m.unwrap() - 123.4).abs() < 0.11);
        let second = route.points[1];
        assert!(
            close(second.position.lat_deg(), -33.5) && close(second.position.lon_deg(), -70.25)
        );
        assert!((second.elevation_m.unwrap() + 12.0).abs() < 0.11);
    }

    #[test]
    fn reads_big_endian_messages_and_the_wider_altitude() {
        let mut bytes = Vec::new();
        bytes.extend(semicircles(10.0).to_be_bytes());
        bytes.extend(semicircles(20.0).to_be_bytes());
        // An altitude too high for the 16-bit field, which is left unset.
        bytes.extend(u16::MAX.to_be_bytes());
        bytes.extend((((13_000.0f64 + 500.0) * 5.0) as u32).to_be_bytes());
        let file = FitBuilder::default()
            .define(
                3,
                MESG_RECORD,
                true,
                &[(0, 4, 0x85), (1, 4, 0x85), (2, 2, 0x84), (78, 4, 0x86)],
            )
            .data(3, &bytes)
            .build();
        let route = parse_fit(&file).unwrap();
        let point = route.points[0];
        assert!(close(point.position.lat_deg(), 10.0) && close(point.position.lon_deg(), 20.0));
        assert!((point.elevation_m.unwrap() - 13_000.0).abs() < 0.11);
        assert_eq!(route.name, None);
    }

    #[test]
    fn records_without_a_position_are_skipped_and_others_without_altitude_kept() {
        let mut no_position = Vec::new();
        no_position.extend(i32::MAX.to_le_bytes());
        no_position.extend(i32::MAX.to_le_bytes());
        no_position.extend(altitude(50.0).to_le_bytes());
        let mut no_altitude = Vec::new();
        no_altitude.extend(semicircles(1.0).to_le_bytes());
        no_altitude.extend(semicircles(2.0).to_le_bytes());
        no_altitude.extend(u16::MAX.to_le_bytes());
        let file = FitBuilder::default()
            .define(0, MESG_RECORD, false, &RECORD)
            .data(0, &no_position)
            .data(0, &no_altitude)
            .build();
        let route = parse_fit(&file).unwrap();
        assert_eq!(route.points.len(), 1);
        assert_eq!(route.points[0].elevation_m, None);
        assert!(!route.has_elevation());
    }

    #[test]
    fn other_messages_and_developer_fields_are_skipped() {
        // A definition with the developer flag: one ordinary field and two
        // developer fields of 3 and 5 bytes.
        let developer_definition = [
            0x40 | 0x20 | 2, // definition, developer data, local type 2
            0,
            0,
            MESG_RECORD as u8,
            0,
            2,
            0,
            4,
            0x85,
            1,
            4,
            0x85,
            2, // two developer fields
            0,
            3,
            0,
            1,
            5,
            0,
        ];
        let mut with_developer = Vec::new();
        with_developer.extend(semicircles(5.0).to_le_bytes());
        with_developer.extend(semicircles(6.0).to_le_bytes());
        with_developer.extend([9; 8]);
        let file = FitBuilder::default()
            // An unknown message with a field of an odd size.
            .define(5, 9999, false, &[(1, 7, 0x0D), (2, 1, 0x02)])
            .data(5, &[1, 2, 3, 4, 5, 6, 7, 8])
            .define(0, MESG_RECORD, false, &RECORD)
            .data(0, &record(3.0, 4.0, 10.0))
            .data(5, &[0; 8])
            .raw(&developer_definition)
            .data(2, &with_developer)
            // Redefining a local type changes what its messages mean.
            .define(5, MESG_RECORD, false, &RECORD)
            .data(5, &record(7.0, 8.0, 20.0))
            .build();
        let route = parse_fit(&file).unwrap();
        let latitudes: Vec<f64> = route
            .points
            .iter()
            .map(|point| point.position.lat_deg().round())
            .collect();
        assert_eq!(latitudes, [3.0, 5.0, 7.0]);
    }

    #[test]
    fn chained_files_are_read_one_after_another() {
        let first = FitBuilder::default()
            .define(0, MESG_RECORD, false, &RECORD)
            .data(0, &record(1.0, 1.0, 0.0))
            .build();
        let second = FitBuilder::default()
            .define(0, MESG_RECORD, false, &RECORD)
            .data(0, &record(2.0, 2.0, 0.0))
            .build();
        let mut both = first.clone();
        both.extend(&second);
        assert_eq!(parse_fit(&both).unwrap().points.len(), 2);
        // Rubbish after a complete file is ignored.
        let mut trailing = first;
        trailing.extend(b"not a fit file");
        assert_eq!(parse_fit(&trailing).unwrap().points.len(), 1);
    }

    #[test]
    fn a_12_byte_header_and_an_unset_header_checksum_are_accepted() {
        let file = FitBuilder::default()
            .define(0, MESG_RECORD, false, &RECORD)
            .data(0, &record(1.0, 1.0, 0.0))
            .build();
        // Clear the header checksum and redo the file checksum.
        let mut unset = file.clone();
        unset[12] = 0;
        unset[13] = 0;
        let end = unset.len() - 2;
        let sum = crc(&unset[..end]);
        unset[end..].copy_from_slice(&sum.to_le_bytes());
        assert_eq!(parse_fit(&unset).unwrap().points.len(), 1);

        // The same data behind a 12-byte header.
        let mut short = file[..12].to_vec();
        short[0] = 12;
        short.extend(&file[14..file.len() - 2]);
        let sum = crc(&short);
        short.extend(sum.to_le_bytes());
        assert_eq!(parse_fit(&short).unwrap().points.len(), 1);
    }

    #[test]
    fn damaged_files_are_rejected() {
        let file = FitBuilder::default()
            .define(0, MESG_RECORD, false, &RECORD)
            .data(0, &record(1.0, 1.0, 0.0))
            .data(0, &record(2.0, 2.0, 0.0))
            .build();
        let is_fit_error =
            |result: Result<RawRoute, RouteError>| matches!(result, Err(RouteError::Fit(_)));

        // A flipped bit in the data.
        let mut flipped = file.clone();
        flipped[30] ^= 0x10;
        assert!(is_fit_error(parse_fit(&flipped)));
        // A flipped bit in the header.
        let mut header = file.clone();
        header[2] ^= 0x01;
        assert!(is_fit_error(parse_fit(&header)));
        // Cut short.
        assert!(is_fit_error(parse_fit(&file[..file.len() - 5])));
        // Not FIT at all.
        assert!(!is_fit(b"<?xml version=\"1.0\"?><gpx></gpx>"));
        assert!(is_fit_error(parse_fit(
            b"<?xml version=\"1.0\"?><gpx></gpx>"
        )));

        // A data message without a definition, and a compressed timestamp
        // header: well-formed files that cannot be read.
        let undefined = FitBuilder::default().data(4, &[0; 4]).build();
        assert!(is_fit_error(parse_fit(&undefined)));
        let compressed = FitBuilder::default()
            .define(0, MESG_RECORD, false, &RECORD)
            .raw(&[0x80])
            .raw(&record(1.0, 1.0, 0.0))
            .build();
        assert!(is_fit_error(parse_fit(&compressed)));
        // A definition that claims more fields than there is data.
        let overrun = FitBuilder::default().raw(&[0x40, 0, 0, 20, 0, 200]).build();
        assert!(is_fit_error(parse_fit(&overrun)));
    }

    #[test]
    fn a_file_without_positions_has_no_points() {
        let file = FitBuilder::default()
            .define(0, 0, false, &[(0, 1, 0x00)])
            .data(0, &[6])
            .build();
        assert!(matches!(parse_fit(&file), Err(RouteError::NoPoints)));
    }
}
