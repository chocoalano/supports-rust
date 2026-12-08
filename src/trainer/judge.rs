//! Perintah ke model bahasa untuk pelatih. Bentuknya dipilih dari uji dengan model asli:
//! pertanyaan ya/tidak dengan contoh jauh lebih andal daripada penilaian bebas.

use serde_json::{Value, json};

use crate::rag::assistant::{Generator, Message};

const GRADER: &str =
    "Anda memeriksa jawaban siswa. Susunan kata boleh berbeda; yang dinilai maknanya.";
/// (pertanyaan, kunci, jawaban, sama?)
type Example = (&'static str, &'static str, &'static str, bool);
const QUIZ_EXAMPLES: &[Example] = &[
    ("Kapan loket tutup?", "Pukul 16.00.", "jam 4 sore", true),
    ("Berapa buku boleh dipinjam?", "3 buku.", "lima buku", false),
    (
        "Boleh makan di ruang baca?",
        "Tidak boleh.",
        "dilarang",
        true,
    ),
    (
        "Di mana mengembalikan buku?",
        "Di loket depan.",
        "di parkiran",
        false,
    ),
];
const REPLY_EXAMPLES: &[Example] = &[
    (
        "Kapan loket tutup?",
        "Pukul 16.00.",
        "Mohon maaf Kak, loket kami tutup jam 4 sore ya.",
        true,
    ),
    (
        "Berapa buku boleh dipinjam?",
        "3 buku.",
        "Boleh lima buku Kak.",
        false,
    ),
    (
        "Boleh makan di ruang baca?",
        "Tidak boleh.",
        "Mohon maaf, di ruang baca dilarang makan ya Kak.",
        true,
    ),
    (
        "Di mana mengembalikan buku?",
        "Di loket depan.",
        "Baik Kak, nanti kami bantu.",
        false,
    ),
];
const POLITENESS: &str = "Anda memeriksa kesopanan balasan petugas layanan pelanggan.";
const POLITENESS_EXAMPLES: &[(&str, bool)] = &[
    ("Baik Kak, mohon ditunggu ya, kami bantu cek.", true),
    ("Itu urusan situ.", false),
    (
        "Mohon maaf Kak, untuk barang itu tidak dapat ditukar.",
        true,
    ),
    ("Baca sendiri dong aturannya.", false),
    ("Tidak bisa.", false),
];
const CUSTOMER: &str = "Ubah pertanyaan menjadi satu pesan chat dari pelanggan toko. Artinya \
                        harus tetap sama. Tulis pesannya saja.";
const CUSTOMER_EXAMPLES: &[(&str, &str)] = &[
    (
        "Berapa jam layanan toko?",
        "Halo, saya mau tanya, tokonya buka dari jam berapa sampai jam berapa ya?",
    ),
    (
        "Apakah bisa bayar di tempat?",
        "Kak, saya bisa bayarnya pas barang sampai tidak?",
    ),
];
const DRAFTER: &str = "Anda pembuat soal pelatihan karyawan. Dari MATERI, buat 3 soal berbeda. \
                       Untuk tiap soal: salin dulu satu kalimat MATERI ke 'kutipan', lalu tulis \
                       'pertanyaan' yang jawabannya ada di kalimat itu, lalu 'jawaban' singkat. \
                       Bahasa Indonesia.";

fn message(role: &'static str, content: impl Into<String>) -> Message {
    Message {
        role,
        content: content.into(),
    }
}

/// Satu pertanyaan ya/tidak dengan contoh; keluaran yang tidak sesuai adalah kegagalan,
/// bukan "tidak".
fn yes_no(
    model: &dyn Generator,
    system: &str,
    examples: impl Iterator<Item = (String, bool)>,
    asked: String,
    field: &str,
) -> Result<bool, String> {
    let mut messages = vec![message("system", system)];
    for (example, verdict) in examples {
        messages.push(message("user", example));
        messages.push(message("assistant", format!("{{\"{field}\": {verdict}}}")));
    }
    messages.push(message("user", asked));
    let schema = json!({
        "type": "object",
        "properties": { field: { "type": "boolean" } },
        "required": [field],
    });
    let reply = model.structured(&messages, &schema, 0.0, 200)?;
    reply[field]
        .as_bool()
        .ok_or_else(|| format!("jawaban model tanpa `{field}`"))
}

fn compared(question: &str, key: &str, given: &str) -> String {
    format!(
        "Pertanyaan: {question}\nKunci: {key}\nJawaban siswa: {given}\n\
         Apakah jawaban siswa bermakna sama dengan kunci?"
    )
}

fn matches_key(
    model: &dyn Generator,
    examples: &[Example],
    question: &str,
    key: &str,
    given: &str,
) -> Result<bool, String> {
    let examples = examples.iter().map(|(q, k, g, v)| (compared(q, k, g), *v));
    yes_no(
        model,
        GRADER,
        examples,
        compared(question, key, given),
        "sama",
    )
}

/// Apakah jawaban kuis bermakna sama dengan kunci.
pub fn same_answer(
    model: &dyn Generator,
    question: &str,
    key: &str,
    given: &str,
) -> Result<bool, String> {
    matches_key(model, QUIZ_EXAMPLES, question, key, given)
}

/// Apakah balasan petugas menyampaikan isi SOP.
pub fn follows_sop(
    model: &dyn Generator,
    question: &str,
    key: &str,
    reply: &str,
) -> Result<bool, String> {
    matches_key(model, REPLY_EXAMPLES, question, key, reply)
}

pub fn polite(model: &dyn Generator, reply: &str) -> Result<bool, String> {
    let asked = |text: &str| format!("Balasan: {text}");
    let examples = POLITENESS_EXAMPLES.iter().map(|(t, v)| (asked(t), *v));
    yes_no(model, POLITENESS, examples, asked(reply), "sopan")
}

/// Pertanyaan soal sebagai pesan pelanggan; bila model diam, pertanyaannya sendiri dipakai.
pub fn as_customer(model: &dyn Generator, question: &str) -> Result<String, String> {
    let mut messages = vec![message("system", CUSTOMER)];
    for (example, rewritten) in CUSTOMER_EXAMPLES {
        messages.push(message("user", *example));
        messages.push(message("assistant", *rewritten));
    }
    messages.push(message("user", question));
    let mut text = String::new();
    model.generate(&messages, &mut |part| {
        text.push_str(part);
        true
    })?;
    let text = text.trim();
    Ok(match text.is_empty() {
        true => question.to_string(),
        false => text.to_string(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub quote: String,
    pub question: String,
    pub answer: String,
}

/// Huruf dan angka saja, supaya tanda Markdown dan ganti baris tidak membedakan.
fn plain(text: &str) -> String {
    let words: Vec<String> = text
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect();
    format!(" {} ", words.join(" "))
}

/// Draf yang kutipannya tidak ada di materi dibuang: soalnya kemungkinan dikarang.
fn drafts_from(material: &str, reply: &Value) -> Result<Vec<Draft>, String> {
    let list = reply["soal"]
        .as_array()
        .ok_or("jawaban model tanpa `soal`")?;
    let material = plain(material);
    let text =
        |item: &Value, field: &str| item[field].as_str().unwrap_or_default().trim().to_string();
    Ok(list
        .iter()
        .map(|item| Draft {
            quote: text(item, "kutipan"),
            question: text(item, "pertanyaan"),
            answer: text(item, "jawaban"),
        })
        .filter(|d| !d.question.is_empty() && !d.answer.is_empty())
        .filter(|d| {
            let quote = plain(&d.quote);
            quote.trim() != "" && material.contains(&quote)
        })
        .collect())
}

pub fn draft(model: &dyn Generator, material: &str) -> Result<Vec<Draft>, String> {
    let messages = [
        message("system", DRAFTER),
        message("user", format!("MATERI:\n{material}")),
    ];
    let text = json!({ "type": "string" });
    let schema = json!({
        "type": "object",
        "properties": { "soal": {
            "type": "array",
            "minItems": 3,
            "maxItems": 3,
            "items": {
                "type": "object",
                "properties": { "kutipan": text, "pertanyaan": text, "jawaban": text },
                "required": ["kutipan", "pertanyaan", "jawaban"],
            },
        }},
        "required": ["soal"],
    });
    drafts_from(material, &model.structured(&messages, &schema, 0.4, 700)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_draft_is_kept_only_when_its_quote_is_really_in_the_material() {
        let material = "# Retur\n\nBarang bisa kembali maksimal **7 hari**\nsejak diterima.";
        let reply = json!({"soal": [
            {"kutipan": "Barang bisa kembali maksimal 7 hari sejak diterima.",
             "pertanyaan": "Berapa hari batas retur?", "jawaban": "7 hari"},
            {"kutipan": "Uang kembali dalam 3 hari.",
             "pertanyaan": "Kapan uang kembali?", "jawaban": "3 hari"},
            {"kutipan": "Barang bisa kembali", "pertanyaan": "  ", "jawaban": "ya"},
        ]});
        let kept = drafts_from(material, &reply).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].question, "Berapa hari batas retur?");
        assert!(drafts_from(material, &json!({"lain": []})).is_err());
    }
}
