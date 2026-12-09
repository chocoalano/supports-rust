//! Melonggarkan bentuk tetap yang tertulis di model ONNX.
//!
//! YuNet 2023mar menyatakan masukan `1x3x640x640`, padahal grafnya berlaku untuk ukuran apa pun
//! (Reshape `[1,-1,C]`, Resize berskala) dan `FaceDetectorYN` OpenCV menjalankannya pada ukuran
//! citra yang dipad ke kelipatan 32. ONNX Runtime menolak ukuran lain selama bentuk itu tertulis,
//! jadi bentuk masukan dan keluaran graf dihapus dan `value_info` (anotasi bentuk antara) dibuang.
//! Bobot dan simpul tidak disentuh; berkas di disk tetap yang diperiksa SHA-256-nya.

/// Nomor field protobuf ONNX yang disentuh.
const MODEL_GRAPH: u32 = 7;
const GRAPH_INPUT: u32 = 11;
const GRAPH_OUTPUT: u32 = 12;
const GRAPH_VALUE_INFO: u32 = 13;
const VALUE_INFO_TYPE: u32 = 2;
const TYPE_TENSOR: u32 = 1;
const TENSOR_SHAPE: u32 = 2;

const WIRE_VARINT: u64 = 0;
const WIRE_I64: u64 = 1;
const WIRE_LEN: u64 = 2;
const WIRE_I32: u64 = 5;

/// Model dengan bentuk masukan/keluaran graf dihapus; `None` bila bukan protobuf yang terbaca.
pub fn free_shapes(model: &[u8]) -> Option<Vec<u8>> {
    rewrite(model, &mut |field, graph| {
        if field != MODEL_GRAPH {
            return Some(Edit::Keep);
        }
        rewrite(graph, &mut |field, value| match field {
            GRAPH_INPUT | GRAPH_OUTPUT => strip_shape(value).map(Edit::Replace),
            GRAPH_VALUE_INFO => Some(Edit::Drop),
            _ => Some(Edit::Keep),
        })
        .map(Edit::Replace)
    })
}

/// `ValueInfoProto.type.tensor_type.shape` dihapus; jenis elemen tetap.
fn strip_shape(value_info: &[u8]) -> Option<Vec<u8>> {
    rewrite(value_info, &mut |field, ty| {
        if field != VALUE_INFO_TYPE {
            return Some(Edit::Keep);
        }
        rewrite(ty, &mut |field, tensor| {
            if field != TYPE_TENSOR {
                return Some(Edit::Keep);
            }
            rewrite(tensor, &mut |field, _| {
                Some(if field == TENSOR_SHAPE {
                    Edit::Drop
                } else {
                    Edit::Keep
                })
            })
            .map(Edit::Replace)
        })
        .map(Edit::Replace)
    })
}

enum Edit {
    Keep,
    Drop,
    Replace(Vec<u8>),
}

fn read_varint(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *buf.get(*pos)?;
        *pos += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

fn write_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

/// Menyalin pesan field demi field; `edit` memutuskan nasib tiap field berpanjang (wire type 2),
/// field lain disalin apa adanya. `None` bila pesan rusak atau `edit` menolak.
fn rewrite(msg: &[u8], edit: &mut dyn FnMut(u32, &[u8]) -> Option<Edit>) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(msg.len());
    let mut pos = 0;
    while pos < msg.len() {
        let start = pos;
        let key = read_varint(msg, &mut pos)?;
        let field = u32::try_from(key >> 3).ok()?;
        match key & 7 {
            WIRE_VARINT => {
                read_varint(msg, &mut pos)?;
            }
            WIRE_I64 => pos = pos.checked_add(8)?,
            WIRE_I32 => pos = pos.checked_add(4)?,
            WIRE_LEN => {
                let len = usize::try_from(read_varint(msg, &mut pos)?).ok()?;
                let end = pos.checked_add(len)?;
                let payload = msg.get(pos..end)?;
                pos = end;
                match edit(field, payload)? {
                    Edit::Keep => out.extend_from_slice(&msg[start..end]),
                    Edit::Drop => {}
                    Edit::Replace(new) => {
                        write_varint(&mut out, key);
                        write_varint(&mut out, new.len() as u64);
                        out.extend_from_slice(&new);
                    }
                }
                continue;
            }
            _ => return None,
        }
        out.extend_from_slice(msg.get(start..pos)?);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(number: u32, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        write_varint(&mut out, u64::from(number) << 3 | WIRE_LEN);
        write_varint(&mut out, payload.len() as u64);
        out.extend_from_slice(payload);
        out
    }

    fn varint_field(number: u32, value: u64) -> Vec<u8> {
        let mut out = Vec::new();
        write_varint(&mut out, u64::from(number) << 3);
        write_varint(&mut out, value);
        out
    }

    /// `ValueInfoProto` tensor float dengan dimensi tetap (atau tanpa bentuk bila `dims` kosong).
    fn value_info(name: &str, dims: &[u64]) -> Vec<u8> {
        let mut tensor = varint_field(1, 1);
        if !dims.is_empty() {
            let shape: Vec<u8> = dims
                .iter()
                .flat_map(|&d| field(1, &varint_field(1, d)))
                .collect();
            tensor.extend(field(TENSOR_SHAPE, &shape));
        }
        let mut info = field(1, name.as_bytes());
        info.extend(field(VALUE_INFO_TYPE, &field(TYPE_TENSOR, &tensor)));
        info
    }

    fn model(graph_fields: &[Vec<u8>]) -> Vec<u8> {
        let mut m = varint_field(1, 6);
        m.extend(field(2, b"pytorch"));
        m.extend(field(MODEL_GRAPH, &graph_fields.concat()));
        m
    }

    #[test]
    fn shapes_are_removed_and_everything_else_is_kept() {
        let node = field(1, b"simpul-utuh");
        let initializer = field(5, &[1, 2, 3, 0xff]);
        let before = model(&[
            node.clone(),
            initializer.clone(),
            field(GRAPH_INPUT, &value_info("input", &[1, 3, 640, 640])),
            field(GRAPH_OUTPUT, &value_info("cls_8", &[1, 6400, 1])),
            field(GRAPH_VALUE_INFO, &value_info("antara", &[1, 16, 320, 320])),
        ]);
        let after = free_shapes(&before).unwrap();
        let want = model(&[
            node,
            initializer,
            field(GRAPH_INPUT, &value_info("input", &[])),
            field(GRAPH_OUTPUT, &value_info("cls_8", &[])),
        ]);
        assert_eq!(after, want);
        // Sekali jalan sudah cukup: menjalankannya lagi tidak mengubah apa pun.
        assert_eq!(free_shapes(&after).unwrap(), after);
    }

    #[test]
    fn broken_protobuf_is_refused() {
        let good = model(&[field(GRAPH_INPUT, &value_info("input", &[1, 3, 8, 8]))]);
        assert!(free_shapes(&good[..good.len() - 3]).is_none());
        assert!(free_shapes(&[0x0b]).is_none()); // wire type 3 (grup) tidak dipakai ONNX
        assert!(free_shapes(&[0x3a, 0xff, 0xff, 0xff, 0xff, 0x0f]).is_none());
        assert_eq!(free_shapes(&[]), Some(Vec::new()));
    }
}
