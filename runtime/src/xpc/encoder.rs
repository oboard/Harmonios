//! Zero-allocation XPC and Mach message reply encoder / builder.

use super::decoder::XpcDecoder;
use super::types::*;
use crate::mig::ids::MiscMachRoutine;
use crate::mig::PortDisposition;

pub struct XpcEncoder;

impl XpcEncoder {
    #[inline]
    pub fn put_word(bytes: &mut [u8], at: usize, value: u32) {
        if at + 4 <= bytes.len() {
            bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
    }

    #[inline]
    pub fn put_quad(bytes: &mut [u8], at: usize, value: u64) {
        if at + 8 <= bytes.len() {
            bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
    }
}

fn write_key_into(buf: &mut [u8], cursor: &mut usize, key: &[u8]) -> Option<()> {
    let has_null = key.last() == Some(&0);
    let total_len = if has_null {
        key.len()
    } else {
        key.len().checked_add(1)?
    };
    let padded_len = XpcDecoder::padded(total_len)?;
    if cursor.checked_add(padded_len)? > buf.len() {
        return None;
    }
    buf[*cursor..*cursor + key.len()].copy_from_slice(key);
    if !has_null {
        buf[*cursor + key.len()] = 0;
    }
    buf[*cursor + total_len..*cursor + padded_len].fill(0);
    *cursor += padded_len;
    Some(())
}

fn write_string_value(buf: &mut [u8], cursor: &mut usize, val: &[u8]) -> Option<()> {
    let has_null = val.last() == Some(&0);
    let str_len = if has_null {
        val.len()
    } else {
        val.len().checked_add(1)?
    };
    let padded_len = XpcDecoder::padded(str_len)?;
    let total_needed = 8usize.checked_add(padded_len)?;
    if cursor.checked_add(total_needed)? > buf.len() {
        return None;
    }
    XpcEncoder::put_word(buf, *cursor, XPC_TYPE_STRING);
    XpcEncoder::put_word(buf, *cursor + 4, str_len as u32);
    *cursor += 8;
    buf[*cursor..*cursor + val.len()].copy_from_slice(val);
    if !has_null {
        buf[*cursor + val.len()] = 0;
    }
    buf[*cursor + str_len..*cursor + padded_len].fill(0);
    *cursor += padded_len;
    Some(())
}

fn write_data_value(buf: &mut [u8], cursor: &mut usize, val: &[u8]) -> Option<()> {
    let padded_len = XpcDecoder::padded(val.len())?;
    let total_needed = 8usize.checked_add(padded_len)?;
    if cursor.checked_add(total_needed)? > buf.len() {
        return None;
    }
    XpcEncoder::put_word(buf, *cursor, XPC_TYPE_DATA);
    XpcEncoder::put_word(buf, *cursor + 4, val.len() as u32);
    *cursor += 8;
    buf[*cursor..*cursor + val.len()].copy_from_slice(val);
    buf[*cursor + val.len()..*cursor + padded_len].fill(0);
    *cursor += padded_len;
    Some(())
}

pub struct XpcReplyBuilder<'a> {
    buf: &'a mut [u8],
    cursor: usize,
    dict_length_offset: usize,
    dict_content_start: usize,
    dict_entry_count: u32,
}

impl<'a> XpcReplyBuilder<'a> {
    /// Initialize a simple Mach message reply carrying an XPC root dictionary.
    pub fn new_simple(buf: &'a mut [u8], reply_port: u32) -> Option<Self> {
        if buf.len() < 44 {
            return None;
        }
        buf[..44].fill(0);
        XpcEncoder::put_word(buf, 0, 0x1200);
        XpcEncoder::put_word(buf, 12, reply_port);
        XpcEncoder::put_word(buf, 20, MiscMachRoutine::XpcReply.raw());
        XpcEncoder::put_word(buf, 24, XPC_MAGIC);
        XpcEncoder::put_word(buf, 28, XPC_VERSION);
        XpcEncoder::put_word(buf, 32, XPC_TYPE_DICTIONARY);
        Some(Self {
            buf,
            cursor: 44,
            dict_length_offset: 36,
            dict_content_start: 40,
            dict_entry_count: 0,
        })
    }

    /// Initialize a complex Mach message reply carrying multiple port descriptors and an XPC dictionary.
    pub fn new_complex_with_ports(
        buf: &'a mut [u8],
        reply_port: u32,
        ports: &[(u32, PortDisposition)],
    ) -> Option<Self> {
        let desc_bytes = ports.len().checked_mul(12)?;
        let xpc_start = 28usize.checked_add(desc_bytes)?;
        let header_end = xpc_start.checked_add(20)?;
        if buf.len() < header_end {
            return None;
        }
        buf[..header_end].fill(0);
        XpcEncoder::put_word(buf, 0, 0x8000_1200);
        XpcEncoder::put_word(buf, 8, 0);
        XpcEncoder::put_word(buf, 12, reply_port);
        XpcEncoder::put_word(buf, 20, MiscMachRoutine::XpcReply.raw());
        XpcEncoder::put_word(buf, 24, ports.len() as u32);
        for (idx, &(port, disposition)) in ports.iter().enumerate() {
            let off = 28 + idx * 12;
            XpcEncoder::put_word(buf, off, port);
            XpcEncoder::put_word(buf, off + 4, 0);
            XpcEncoder::put_word(buf, off + 8, disposition.descriptor_word());
        }
        XpcEncoder::put_word(buf, xpc_start, XPC_MAGIC);
        XpcEncoder::put_word(buf, xpc_start + 4, XPC_VERSION);
        XpcEncoder::put_word(buf, xpc_start + 8, XPC_TYPE_DICTIONARY);
        Some(Self {
            buf,
            cursor: header_end,
            dict_length_offset: xpc_start + 12,
            dict_content_start: xpc_start + 16,
            dict_entry_count: 0,
        })
    }

    /// Initialize a complex Mach message reply carrying 1 port descriptor with
    /// explicit disposition (e.g. MoveSend for lookup, MoveReceive for check-in).
    pub fn new_complex_with_port_disposition(
        buf: &'a mut [u8],
        reply_port: u32,
        service_port: u32,
        disposition: PortDisposition,
    ) -> Option<Self> {
        Self::new_complex_with_ports(buf, reply_port, &[(service_port, disposition)])
    }

    /// Initialize a complex Mach message reply carrying 1 port descriptor and an XPC dictionary.
    pub fn new_complex_with_port(
        buf: &'a mut [u8],
        reply_port: u32,
        service_port: u32,
    ) -> Option<Self> {
        Self::new_complex_with_port_disposition(
            buf,
            reply_port,
            service_port,
            PortDisposition::MoveSend,
        )
    }

    fn write_key(&mut self, key: &[u8]) -> Option<()> {
        write_key_into(self.buf, &mut self.cursor, key)
    }

    pub fn put_null(&mut self, key: &[u8]) -> Option<()> {
        self.write_key(key)?;
        if self.cursor.checked_add(4)? > self.buf.len() {
            return None;
        }
        XpcEncoder::put_word(self.buf, self.cursor, XPC_TYPE_NULL);
        self.cursor += 4;
        self.dict_entry_count += 1;
        Some(())
    }

    pub fn put_int64(&mut self, key: &[u8], val: i64) -> Option<()> {
        self.write_key(key)?;
        if self.cursor.checked_add(12)? > self.buf.len() {
            return None;
        }
        XpcEncoder::put_word(self.buf, self.cursor, XPC_TYPE_INT64);
        self.cursor += 4;
        self.buf[self.cursor..self.cursor + 8].copy_from_slice(&val.to_le_bytes());
        self.cursor += 8;
        self.dict_entry_count += 1;
        Some(())
    }

    pub fn put_uint64(&mut self, key: &[u8], val: u64) -> Option<()> {
        self.write_key(key)?;
        if self.cursor.checked_add(12)? > self.buf.len() {
            return None;
        }
        XpcEncoder::put_word(self.buf, self.cursor, XPC_TYPE_UINT64);
        self.cursor += 4;
        self.buf[self.cursor..self.cursor + 8].copy_from_slice(&val.to_le_bytes());
        self.cursor += 8;
        self.dict_entry_count += 1;
        Some(())
    }

    pub fn put_double(&mut self, key: &[u8], val: f64) -> Option<()> {
        self.write_key(key)?;
        if self.cursor.checked_add(12)? > self.buf.len() {
            return None;
        }
        XpcEncoder::put_word(self.buf, self.cursor, XPC_TYPE_DOUBLE);
        self.cursor += 4;
        self.buf[self.cursor..self.cursor + 8].copy_from_slice(&val.to_le_bytes());
        self.cursor += 8;
        self.dict_entry_count += 1;
        Some(())
    }

    pub fn put_date(&mut self, key: &[u8], nanos: i64) -> Option<()> {
        self.write_key(key)?;
        if self.cursor.checked_add(12)? > self.buf.len() {
            return None;
        }
        XpcEncoder::put_word(self.buf, self.cursor, XPC_TYPE_DATE);
        self.cursor += 4;
        self.buf[self.cursor..self.cursor + 8].copy_from_slice(&nanos.to_le_bytes());
        self.cursor += 8;
        self.dict_entry_count += 1;
        Some(())
    }

    pub fn put_bool(&mut self, key: &[u8], val: bool) -> Option<()> {
        self.write_key(key)?;
        if self.cursor.checked_add(8)? > self.buf.len() {
            return None;
        }
        XpcEncoder::put_word(self.buf, self.cursor, XPC_TYPE_BOOL);
        self.cursor += 4;
        XpcEncoder::put_word(self.buf, self.cursor, if val { 1 } else { 0 });
        self.cursor += 4;
        self.dict_entry_count += 1;
        Some(())
    }

    pub fn put_data(&mut self, key: &[u8], val: &[u8]) -> Option<()> {
        self.write_key(key)?;
        write_data_value(self.buf, &mut self.cursor, val)?;
        self.dict_entry_count += 1;
        Some(())
    }

    pub fn put_fd(&mut self, key: &[u8]) -> Option<()> {
        self.write_key(key)?;
        if self.cursor.checked_add(4)? > self.buf.len() {
            return None;
        }
        XpcEncoder::put_word(self.buf, self.cursor, XPC_TYPE_FD);
        self.cursor += 4;
        self.dict_entry_count += 1;
        Some(())
    }

    pub fn put_shmem(&mut self, key: &[u8], flags: u32) -> Option<()> {
        self.write_key(key)?;
        if self.cursor.checked_add(8)? > self.buf.len() {
            return None;
        }
        XpcEncoder::put_word(self.buf, self.cursor, XPC_TYPE_SHMEM);
        XpcEncoder::put_word(self.buf, self.cursor + 4, flags);
        self.cursor += 8;
        self.dict_entry_count += 1;
        Some(())
    }

    pub fn put_endpoint(&mut self, key: &[u8]) -> Option<()> {
        self.write_key(key)?;
        if self.cursor.checked_add(4)? > self.buf.len() {
            return None;
        }
        XpcEncoder::put_word(self.buf, self.cursor, XPC_TYPE_ENDPOINT);
        self.cursor += 4;
        self.dict_entry_count += 1;
        Some(())
    }

    pub fn put_mach_send(&mut self, key: &[u8]) -> Option<()> {
        self.write_key(key)?;
        if self.cursor.checked_add(4)? > self.buf.len() {
            return None;
        }
        XpcEncoder::put_word(self.buf, self.cursor, XPC_TYPE_MACH_SEND);
        self.cursor += 4;
        self.dict_entry_count += 1;
        Some(())
    }

    pub fn put_mach_recv(&mut self, key: &[u8]) -> Option<()> {
        self.write_key(key)?;
        if self.cursor.checked_add(4)? > self.buf.len() {
            return None;
        }
        XpcEncoder::put_word(self.buf, self.cursor, XPC_TYPE_MACH_RECV);
        self.cursor += 4;
        self.dict_entry_count += 1;
        Some(())
    }

    pub fn put_string(&mut self, key: &[u8], val: &[u8]) -> Option<()> {
        self.write_key(key)?;
        write_string_value(self.buf, &mut self.cursor, val)?;
        self.dict_entry_count += 1;
        Some(())
    }

    pub fn set_message_id(&mut self, id: u32) {
        XpcEncoder::put_word(self.buf, 20, id);
    }

    pub fn put_uuid(&mut self, key: &[u8], uuid: &[u8; 16]) -> Option<()> {
        self.write_key(key)?;
        if self.cursor.checked_add(20)? > self.buf.len() {
            return None;
        }
        XpcEncoder::put_word(self.buf, self.cursor, XPC_TYPE_UUID);
        self.cursor += 4;
        self.buf[self.cursor..self.cursor + 16].copy_from_slice(uuid);
        self.cursor += 16;
        self.dict_entry_count += 1;
        Some(())
    }

    pub fn put_empty_dict(&mut self, key: &[u8]) -> Option<()> {
        self.write_key(key)?;
        if self.cursor.checked_add(12)? > self.buf.len() {
            return None;
        }
        XpcEncoder::put_word(self.buf, self.cursor, XPC_TYPE_DICTIONARY);
        XpcEncoder::put_word(self.buf, self.cursor + 4, 4);
        XpcEncoder::put_word(self.buf, self.cursor + 8, 0);
        self.cursor += 12;
        self.dict_entry_count += 1;
        Some(())
    }

    pub fn put_empty_array(&mut self, key: &[u8]) -> Option<()> {
        self.write_key(key)?;
        if self.cursor.checked_add(12)? > self.buf.len() {
            return None;
        }
        XpcEncoder::put_word(self.buf, self.cursor, XPC_TYPE_ARRAY);
        XpcEncoder::put_word(self.buf, self.cursor + 4, 4);
        XpcEncoder::put_word(self.buf, self.cursor + 8, 0);
        self.cursor += 12;
        self.dict_entry_count += 1;
        Some(())
    }

    pub fn put_raw_value(&mut self, key: &[u8], raw_value: &[u8]) -> Option<()> {
        self.write_key(key)?;
        if self.cursor.checked_add(raw_value.len())? > self.buf.len() {
            return None;
        }
        self.buf[self.cursor..self.cursor + raw_value.len()].copy_from_slice(raw_value);
        self.cursor += raw_value.len();
        self.dict_entry_count += 1;
        Some(())
    }

    /// Complete serialization and return the total Mach message byte count.
    pub fn finish(self) -> Option<usize> {
        let total_size = self.cursor;
        let dict_payload_size = total_size.checked_sub(self.dict_content_start)?;
        XpcEncoder::put_word(self.buf, 4, total_size as u32);
        XpcEncoder::put_word(self.buf, self.dict_length_offset, dict_payload_size as u32);
        XpcEncoder::put_word(self.buf, self.dict_content_start, self.dict_entry_count);
        Some(total_size)
    }
}

/// Zero-allocation encoder for a standalone nested XPC dictionary value.
pub struct XpcDictValueBuilder<'a> {
    buf: &'a mut [u8],
    cursor: usize,
    entry_count: u32,
}

impl<'a> XpcDictValueBuilder<'a> {
    pub fn new(buf: &'a mut [u8]) -> Option<Self> {
        if buf.len() < 12 {
            return None;
        }
        XpcEncoder::put_word(buf, 0, XPC_TYPE_DICTIONARY);
        XpcEncoder::put_word(buf, 4, 0);
        XpcEncoder::put_word(buf, 8, 0);
        Some(Self {
            buf,
            cursor: 12,
            entry_count: 0,
        })
    }

    fn write_key(&mut self, key: &[u8]) -> Option<()> {
        write_key_into(self.buf, &mut self.cursor, key)
    }

    pub fn put_null(&mut self, key: &[u8]) -> Option<()> {
        self.write_key(key)?;
        if self.cursor.checked_add(4)? > self.buf.len() {
            return None;
        }
        XpcEncoder::put_word(self.buf, self.cursor, XPC_TYPE_NULL);
        self.cursor += 4;
        self.entry_count += 1;
        Some(())
    }

    pub fn put_int64(&mut self, key: &[u8], val: i64) -> Option<()> {
        self.write_key(key)?;
        if self.cursor.checked_add(12)? > self.buf.len() {
            return None;
        }
        XpcEncoder::put_word(self.buf, self.cursor, XPC_TYPE_INT64);
        self.cursor += 4;
        self.buf[self.cursor..self.cursor + 8].copy_from_slice(&val.to_le_bytes());
        self.cursor += 8;
        self.entry_count += 1;
        Some(())
    }

    pub fn put_uint64(&mut self, key: &[u8], val: u64) -> Option<()> {
        self.write_key(key)?;
        if self.cursor.checked_add(12)? > self.buf.len() {
            return None;
        }
        XpcEncoder::put_word(self.buf, self.cursor, XPC_TYPE_UINT64);
        self.cursor += 4;
        self.buf[self.cursor..self.cursor + 8].copy_from_slice(&val.to_le_bytes());
        self.cursor += 8;
        self.entry_count += 1;
        Some(())
    }

    pub fn put_double(&mut self, key: &[u8], val: f64) -> Option<()> {
        self.write_key(key)?;
        if self.cursor.checked_add(12)? > self.buf.len() {
            return None;
        }
        XpcEncoder::put_word(self.buf, self.cursor, XPC_TYPE_DOUBLE);
        self.cursor += 4;
        self.buf[self.cursor..self.cursor + 8].copy_from_slice(&val.to_le_bytes());
        self.cursor += 8;
        self.entry_count += 1;
        Some(())
    }

    pub fn put_date(&mut self, key: &[u8], nanos: i64) -> Option<()> {
        self.write_key(key)?;
        if self.cursor.checked_add(12)? > self.buf.len() {
            return None;
        }
        XpcEncoder::put_word(self.buf, self.cursor, XPC_TYPE_DATE);
        self.cursor += 4;
        self.buf[self.cursor..self.cursor + 8].copy_from_slice(&nanos.to_le_bytes());
        self.cursor += 8;
        self.entry_count += 1;
        Some(())
    }

    pub fn put_bool(&mut self, key: &[u8], val: bool) -> Option<()> {
        self.write_key(key)?;
        if self.cursor.checked_add(8)? > self.buf.len() {
            return None;
        }
        XpcEncoder::put_word(self.buf, self.cursor, XPC_TYPE_BOOL);
        self.cursor += 4;
        XpcEncoder::put_word(self.buf, self.cursor, if val { 1 } else { 0 });
        self.cursor += 4;
        self.entry_count += 1;
        Some(())
    }

    pub fn put_data(&mut self, key: &[u8], val: &[u8]) -> Option<()> {
        self.write_key(key)?;
        write_data_value(self.buf, &mut self.cursor, val)?;
        self.entry_count += 1;
        Some(())
    }

    pub fn put_uuid(&mut self, key: &[u8], uuid: &[u8; 16]) -> Option<()> {
        self.write_key(key)?;
        if self.cursor.checked_add(20)? > self.buf.len() {
            return None;
        }
        XpcEncoder::put_word(self.buf, self.cursor, XPC_TYPE_UUID);
        self.cursor += 4;
        self.buf[self.cursor..self.cursor + 16].copy_from_slice(uuid);
        self.cursor += 16;
        self.entry_count += 1;
        Some(())
    }

    pub fn put_string(&mut self, key: &[u8], val: &[u8]) -> Option<()> {
        self.write_key(key)?;
        write_string_value(self.buf, &mut self.cursor, val)?;
        self.entry_count += 1;
        Some(())
    }

    pub fn put_raw_value(&mut self, key: &[u8], raw_value: &[u8]) -> Option<()> {
        self.write_key(key)?;
        if self.cursor.checked_add(raw_value.len())? > self.buf.len() {
            return None;
        }
        self.buf[self.cursor..self.cursor + raw_value.len()].copy_from_slice(raw_value);
        self.cursor += raw_value.len();
        self.entry_count += 1;
        Some(())
    }

    pub fn finish(self) -> usize {
        let payload_size = self.cursor - 8;
        XpcEncoder::put_word(self.buf, 4, payload_size as u32);
        XpcEncoder::put_word(self.buf, 8, self.entry_count);
        self.cursor
    }
}

/// Zero-allocation encoder for a standalone nested XPC array value.
pub struct XpcArrayValueBuilder<'a> {
    buf: &'a mut [u8],
    cursor: usize,
    item_count: u32,
}

impl<'a> XpcArrayValueBuilder<'a> {
    pub fn new(buf: &'a mut [u8]) -> Option<Self> {
        if buf.len() < 12 {
            return None;
        }
        XpcEncoder::put_word(buf, 0, XPC_TYPE_ARRAY);
        XpcEncoder::put_word(buf, 4, 0);
        XpcEncoder::put_word(buf, 8, 0);
        Some(Self {
            buf,
            cursor: 12,
            item_count: 0,
        })
    }

    pub fn push_null(&mut self) -> Option<()> {
        if self.cursor.checked_add(4)? > self.buf.len() {
            return None;
        }
        XpcEncoder::put_word(self.buf, self.cursor, XPC_TYPE_NULL);
        self.cursor += 4;
        self.item_count += 1;
        Some(())
    }

    pub fn push_bool(&mut self, val: bool) -> Option<()> {
        if self.cursor.checked_add(8)? > self.buf.len() {
            return None;
        }
        XpcEncoder::put_word(self.buf, self.cursor, XPC_TYPE_BOOL);
        XpcEncoder::put_word(self.buf, self.cursor + 4, u32::from(val));
        self.cursor += 8;
        self.item_count += 1;
        Some(())
    }

    pub fn push_int64(&mut self, val: i64) -> Option<()> {
        if self.cursor.checked_add(12)? > self.buf.len() {
            return None;
        }
        XpcEncoder::put_word(self.buf, self.cursor, XPC_TYPE_INT64);
        self.buf[self.cursor + 4..self.cursor + 12].copy_from_slice(&val.to_le_bytes());
        self.cursor += 12;
        self.item_count += 1;
        Some(())
    }

    pub fn push_uint64(&mut self, val: u64) -> Option<()> {
        if self.cursor.checked_add(12)? > self.buf.len() {
            return None;
        }
        XpcEncoder::put_word(self.buf, self.cursor, XPC_TYPE_UINT64);
        self.buf[self.cursor + 4..self.cursor + 12].copy_from_slice(&val.to_le_bytes());
        self.cursor += 12;
        self.item_count += 1;
        Some(())
    }

    pub fn push_double(&mut self, val: f64) -> Option<()> {
        if self.cursor.checked_add(12)? > self.buf.len() {
            return None;
        }
        XpcEncoder::put_word(self.buf, self.cursor, XPC_TYPE_DOUBLE);
        self.buf[self.cursor + 4..self.cursor + 12].copy_from_slice(&val.to_le_bytes());
        self.cursor += 12;
        self.item_count += 1;
        Some(())
    }

    pub fn push_string(&mut self, val: &[u8]) -> Option<()> {
        write_string_value(self.buf, &mut self.cursor, val)?;
        self.item_count += 1;
        Some(())
    }

    pub fn push_data(&mut self, val: &[u8]) -> Option<()> {
        write_data_value(self.buf, &mut self.cursor, val)?;
        self.item_count += 1;
        Some(())
    }

    pub fn push_uuid(&mut self, uuid: &[u8; 16]) -> Option<()> {
        if self.cursor.checked_add(20)? > self.buf.len() {
            return None;
        }
        XpcEncoder::put_word(self.buf, self.cursor, XPC_TYPE_UUID);
        self.buf[self.cursor + 4..self.cursor + 20].copy_from_slice(uuid);
        self.cursor += 20;
        self.item_count += 1;
        Some(())
    }

    pub fn push_raw_value(&mut self, raw_value: &[u8]) -> Option<()> {
        if self.cursor.checked_add(raw_value.len())? > self.buf.len() {
            return None;
        }
        self.buf[self.cursor..self.cursor + raw_value.len()].copy_from_slice(raw_value);
        self.cursor += raw_value.len();
        self.item_count += 1;
        Some(())
    }

    pub fn finish(self) -> usize {
        let payload_size = self.cursor - 8;
        XpcEncoder::put_word(self.buf, 4, payload_size as u32);
        XpcEncoder::put_word(self.buf, 8, self.item_count);
        self.cursor
    }
}

impl XpcEncoder {
    pub fn build_bootstrap_service_reply(
        bytes: &mut [u8; 512],
        port: u32,
        service: u32,
        request_pid: u32,
        request_execcnt: u32,
    ) -> usize {
        let mut b =
            XpcReplyBuilder::new_complex_with_port(bytes, port, service).expect("buffer space");
        b.put_mach_send(b"port").expect("put port");
        b.put_uint64(b"req_pid", u64::from(request_pid))
            .expect("put req_pid");
        b.put_uint64(b"rec_execcnt", u64::from(request_execcnt))
            .expect("put rec_execcnt");
        b.finish().expect("finish")
    }

    pub fn build_bootstrap_checkin_reply(
        bytes: &mut [u8; 512],
        port: u32,
        service_recv_port: u32,
        request_pid: u32,
        request_execcnt: u32,
    ) -> usize {
        let mut b = XpcReplyBuilder::new_complex_with_port_disposition(
            bytes,
            port,
            service_recv_port,
            PortDisposition::MoveReceive,
        )
        .expect("buffer space");
        b.put_mach_recv(b"port").expect("put recv port");
        b.put_uint64(b"req_pid", u64::from(request_pid))
            .expect("put req_pid");
        b.put_uint64(b"rec_execcnt", u64::from(request_execcnt))
            .expect("put rec_execcnt");
        b.finish().expect("finish")
    }

    pub fn build_bootstrap_lookup_error(
        bytes: &mut [u8; 512],
        port: u32,
        request_pid: u32,
        request_execcnt: u32,
    ) -> usize {
        let mut b = XpcReplyBuilder::new_simple(bytes, port).expect("buffer space");
        b.put_int64(b"error", 3).expect("put error"); // ESRCH
        b.put_uint64(b"req_pid", u64::from(request_pid))
            .expect("put req_pid");
        b.put_uint64(b"rec_execcnt", u64::from(request_execcnt))
            .expect("put rec_execcnt");
        b.finish().expect("finish")
    }

    pub fn build_rbs_unavailable_reply(bytes: &mut [u8], port: u32) -> usize {
        let mut b = XpcReplyBuilder::new_simple(bytes, port).expect("buffer space");
        b.put_int64(b"__RBSXPCError__", 1)
            .expect("put __RBSXPCError__");
        b.finish().expect("finish")
    }

    pub fn build_preferences_unavailable_reply(bytes: &mut [u8], port: u32) -> usize {
        let mut b = XpcReplyBuilder::new_simple(bytes, port).expect("buffer space");
        b.put_int64(b"CFPreferencesErrorType", 0)
            .expect("put CFPreferencesErrorType");
        b.put_bool(b"CFPreferencesErrorClientFault", false)
            .expect("put CFPreferencesErrorClientFault");
        b.put_string(
            b"CFPreferencesErrorDescription",
            b"Harmonios preferences service is unavailable",
        )
        .expect("put CFPreferencesErrorDescription");
        b.finish().expect("finish")
    }

    pub fn build_connection_invalid_reply(bytes: &mut [u8], port: u32) -> usize {
        let mut b = XpcReplyBuilder::new_simple(bytes, port).expect("buffer space");
        b.put_string(b"XPCErrorDescription", b"Connection invalid")
            .expect("put XPCErrorDescription");
        b.finish().expect("finish")
    }

    pub fn build_service_unavailable_reply(bytes: &mut [u8], port: u32) -> usize {
        let mut b = XpcReplyBuilder::new_simple(bytes, port).expect("buffer space");
        b.put_string(b"XPCErrorDescription", b"Service unavailable")
            .expect("put XPCErrorDescription");
        b.finish().expect("finish")
    }
}
