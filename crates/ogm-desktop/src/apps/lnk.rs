// SPDX-License-Identifier: MIT
//! The target of a Windows shortcut (`.lnk`), read from the file ([MS-SHLLINK]): enough to
//! recognise a program's windows without COM.

fn u16_at(b: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?).into())
}

fn u32_at(b: &[u8], at: usize) -> Option<usize> {
    usize::try_from(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?)).ok()
}

/// The local path a shortcut points to. `None`: not a shortcut, or one without a path (a
/// store app, an advertised installer shortcut).
pub fn target(file: &[u8]) -> Option<String> {
    const HEADER: usize = 0x4c;
    if u32_at(file, 0)? != HEADER {
        return None;
    }
    let flags = u32_at(file, 0x14)?;
    let (has_id_list, has_link_info) = (flags & 1 != 0, flags & 2 != 0);
    if !has_link_info {
        return None;
    }
    let mut at = HEADER;
    if has_id_list {
        at += 2 + u16_at(file, at)?;
    }
    let info = file.get(at..)?;
    let info = info.get(..u32_at(info, 0)?)?;
    if u32_at(info, 8)? & 1 == 0 {
        return None; // On a network share only.
    }
    // Longer headers have the path as UTF-16 too.
    if u32_at(info, 4)? >= 0x24 {
        let text = info.get(u32_at(info, 0x1c)?..)?;
        let units = text
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|u| *u != 0);
        return Some(
            char::decode_utf16(units)
                .map(|c| c.unwrap_or('?'))
                .collect(),
        );
    }
    let text = info.get(u32_at(info, 0x10)?..)?;
    let end = text.iter().position(|b| *b == 0)?;
    // In the system's code page; other letters than ASCII do not match.
    Some(String::from_utf8_lossy(&text[..end]).into_owned())
}

#[cfg(test)]
mod tests {
    use super::target;

    fn link(id_list: &[u8], info: &[u8]) -> Vec<u8> {
        let mut f = vec![0; 0x4c];
        f[0] = 0x4c;
        f[0x14] = 2 | u8::from(!id_list.is_empty());
        if !id_list.is_empty() {
            f.extend((id_list.len() as u16).to_le_bytes());
            f.extend(id_list);
        }
        f.extend(info);
        f
    }

    fn info(header: u32, path: &[u8]) -> Vec<u8> {
        let mut i = Vec::new();
        let size = header + path.len() as u32;
        for v in [size, header, 1, 0, header, 0, 0, header, 0] {
            i.extend(v.to_le_bytes());
        }
        i.truncate(header as usize);
        i.extend(path);
        i
    }

    #[test]
    fn reads_the_target() {
        let ansi = info(0x1c, b"C:\\a\\b.exe\0");
        assert_eq!(target(&link(&[], &ansi)).unwrap(), "C:\\a\\b.exe");
        assert_eq!(target(&link(&[1, 2, 3], &ansi)).unwrap(), "C:\\a\\b.exe");
        let wide: Vec<u8> = "C:\\ä.exe\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(target(&link(&[], &info(0x24, &wide))).unwrap(), "C:\\ä.exe");
        // Cut off anywhere: no panic.
        let whole = link(&[1, 2, 3], &ansi);
        for n in 0..whole.len() {
            assert_eq!(target(&whole[..n]), None);
        }
    }
}
