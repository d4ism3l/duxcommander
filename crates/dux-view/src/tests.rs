use std::fs::{self, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use tempfile::TempDir;

use crate::*;

fn file(dir: &TempDir, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.path().join(name);
    fs::write(&path, bytes).unwrap();
    path
}

/// Límites diminutos para que los cortes de bloque caigan dentro de los datos de prueba.
fn tiny() -> Limits {
    Limits {
        block_size: 16,
        index_granularity: 8,
        search_overlap: 8,
        ..Limits::default()
    }
}

fn open(dir: &TempDir, bytes: &[u8], limits: Limits) -> TextDoc {
    let doc = TextDoc::open(&file(dir, "doc.txt", bytes), None, limits).unwrap();
    index(&doc);
    doc
}

fn index(doc: &TextDoc) -> IndexProgress {
    doc.build_index(&AtomicBool::new(false), &mut |_| {})
        .unwrap()
}

fn texts(doc: &TextDoc, first: u64, count: usize) -> Vec<String> {
    doc.read_lines(first, count)
        .unwrap()
        .into_iter()
        .map(|l| l.text)
        .collect()
}

fn utf16(text: &str, be: bool, bom: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut push = |u: u16| out.extend(if be { u.to_be_bytes() } else { u.to_le_bytes() });
    if bom {
        push(0xFEFF);
    }
    text.encode_utf16().for_each(push);
    out
}

fn find_text(doc: &TextDoc, pattern: &Pattern, from: u64, dir: Direction) -> Option<TextMatch> {
    doc.search(pattern, from, dir, &AtomicBool::new(false), &mut |_| {})
        .unwrap()
}

fn literal(text: &str) -> Pattern {
    Pattern::text(text, false, true, &Limits::default()).unwrap()
}

#[test]
fn el_bom_utf8_se_detecta_y_no_aparece_en_el_texto() {
    let dir = TempDir::new().unwrap();
    let doc = open(&dir, b"\xEF\xBB\xBFhola\nadi\xC3\xB3s\n", Limits::default());
    assert_eq!(doc.encoding(), TextEncoding::Utf8);
    assert!(doc.has_bom());
    assert_eq!(texts(&doc, 0, 10), ["hola", "adiós"]);
    assert_eq!(doc.read_lines(0, 1).unwrap()[0].offset, 3);
}

#[test]
fn utf16_con_bom_se_lee_en_los_dos_ordenes_de_bytes() {
    for be in [false, true] {
        let dir = TempDir::new().unwrap();
        let doc = open(&dir, &utf16("año\r\n€ 😀\r\nfin", be, true), tiny());
        let expected = if be {
            TextEncoding::Utf16Be
        } else {
            TextEncoding::Utf16Le
        };
        assert_eq!(doc.encoding(), expected);
        assert!(doc.has_bom());
        assert_eq!(doc.line_ending(), LineEnding::CrLf);
        assert_eq!(texts(&doc, 0, 10), ["año", "€ 😀", "fin"]);
    }
}

#[test]
fn utf8_valido_sin_bom_se_detecta_como_utf8() {
    let guess = detect_encoding("canción €".as_bytes(), true);
    assert_eq!(
        guess,
        EncodingGuess {
            encoding: TextEncoding::Utf8,
            bom_len: 0
        }
    );
}

#[test]
fn una_muestra_cortada_en_mitad_de_un_caracter_sigue_siendo_utf8() {
    let bytes = "año €".as_bytes();
    let cut = &bytes[..bytes.len() - 1];
    assert_eq!(detect_encoding(cut, false).encoding, TextEncoding::Utf8);
    assert_eq!(
        detect_encoding(cut, true).encoding,
        TextEncoding::Windows1252
    );
}

#[test]
fn utf16_sin_bom_se_detecta_por_heuristica() {
    for be in [false, true] {
        let dir = TempDir::new().unwrap();
        let doc = open(
            &dir,
            &utf16("primera línea\nsegunda\n", be, false),
            Limits::default(),
        );
        let expected = if be {
            TextEncoding::Utf16Be
        } else {
            TextEncoding::Utf16Le
        };
        assert_eq!(doc.encoding(), expected);
        assert!(!doc.has_bom());
        assert_eq!(texts(&doc, 0, 10), ["primera línea", "segunda"]);
    }
}

#[test]
fn lo_que_no_es_utf8_se_lee_como_windows_1252() {
    let dir = TempDir::new().unwrap();
    let doc = open(&dir, b"caf\xE9 10 \x80\n", Limits::default());
    assert_eq!(doc.encoding(), TextEncoding::Windows1252);
    assert_eq!(texts(&doc, 0, 10), ["café 10 €"]);
}

#[test]
fn se_puede_forzar_la_codificacion() {
    let dir = TempDir::new().unwrap();
    let path = file(&dir, "a.txt", b"precio \xA4 \x80\n");
    let read = |label: &str| {
        let forced = TextEncoding::from_label(label);
        assert!(forced.is_some());
        let doc = TextDoc::open(&path, forced, Limits::default()).unwrap();
        index(&doc);
        texts(&doc, 0, 1).remove(0)
    };
    assert_eq!(read("iso-8859-15"), "precio € \u{FFFD}");
    assert_eq!(read("latin1"), "precio ¤ \u{FFFD}");
    assert_eq!(read("windows-1252"), "precio ¤ €");
    assert_eq!(read("utf-8"), "precio \u{FFFD} \u{FFFD}");
}

#[test]
fn las_etiquetas_de_codificacion_no_admitidas_se_rechazan() {
    assert_eq!(
        TextEncoding::from_label("UTF-16LE"),
        Some(TextEncoding::Utf16Le)
    );
    assert_eq!(
        TextEncoding::from_label(" Latin1 "),
        Some(TextEncoding::Latin1)
    );
    assert_eq!(TextEncoding::from_label("shift_jis"), None);
    assert_eq!(TextEncoding::from_label("no-existe"), None);
}

#[test]
fn forzar_utf16_sobre_un_fichero_impar_no_falla() {
    let dir = TempDir::new().unwrap();
    let path = file(&dir, "a.txt", b"abc\ndefg");
    let doc = TextDoc::open(&path, Some(TextEncoding::Utf16Le), tiny()).unwrap();
    index(&doc);
    assert_eq!(doc.line_count(), 1);
    assert_eq!(doc.read_lines(0, 5).unwrap().len(), 1);
}

#[test]
fn se_detectan_los_finales_de_linea() {
    let cases: [(&[u8], LineEnding); 7] = [
        (b"una sola", LineEnding::None),
        (b"a\nb\n", LineEnding::Lf),
        (b"a\r\nb\r\n", LineEnding::CrLf),
        (b"a\rb\r", LineEnding::Cr),
        (b"a\r\nb\nc", LineEnding::Mixed),
        (b"a\rb\nc", LineEnding::Mixed),
        (b"a\r\nb\rc", LineEnding::Mixed),
    ];
    for (bytes, expected) in cases {
        assert_eq!(
            detect_line_ending(bytes, TextEncoding::Utf8, true),
            expected,
            "{bytes:?}"
        );
    }
    let wide = utf16("a\r\nb\r\n", false, false);
    assert_eq!(
        detect_line_ending(&wide, TextEncoding::Utf16Le, true),
        LineEnding::CrLf
    );
}

#[test]
fn un_cr_al_final_de_una_muestra_cortada_no_cuenta_como_cr_suelto() {
    assert_eq!(
        detect_line_ending(b"a\r\nb\r", TextEncoding::Utf8, false),
        LineEnding::CrLf
    );
    assert_eq!(
        detect_line_ending(b"a\r\nb\r", TextEncoding::Utf8, true),
        LineEnding::Mixed
    );
}

#[test]
fn las_lineas_se_parten_igual_con_lf_crlf_y_cr() {
    for sep in ["\n", "\r\n", "\r"] {
        let dir = TempDir::new().unwrap();
        let body = ["uno", "", "tres y algo más largo", "cuatro"].join(sep);
        for limits in [tiny(), Limits::default()] {
            let doc = open(&dir, body.as_bytes(), limits);
            assert_eq!(doc.line_count(), 4, "{sep:?}");
            assert_eq!(
                texts(&doc, 0, 10),
                ["uno", "", "tres y algo más largo", "cuatro"]
            );
            assert_eq!(texts(&doc, 2, 1), ["tres y algo más largo"]);
        }
    }
}

#[test]
fn el_final_de_linea_del_final_no_crea_una_linea_vacia() {
    let dir = TempDir::new().unwrap();
    assert_eq!(open(&dir, b"a\nb\n", tiny()).line_count(), 2);
    assert_eq!(open(&dir, b"a\nb", tiny()).line_count(), 2);
    assert_eq!(open(&dir, b"a\r\n\r\n", tiny()).line_count(), 2);
    assert_eq!(open(&dir, b"\r\r", tiny()).line_count(), 2);
    assert_eq!(open(&dir, b"", tiny()).line_count(), 0);
}

#[test]
fn un_crlf_partido_entre_dos_bloques_es_un_solo_final_de_linea() {
    let dir = TempDir::new().unwrap();
    let mut body = vec![b'x'; 15];
    body.extend(b"\r\nsegunda\r\n");
    let doc = open(&dir, &body, tiny());
    assert_eq!(doc.line_count(), 2);
    assert_eq!(texts(&doc, 0, 5), ["x".repeat(15), "segunda".to_owned()]);
}

#[test]
fn read_lines_respeta_el_tope_de_lineas() {
    let dir = TempDir::new().unwrap();
    let body: String = (0..50).map(|i| format!("línea {i}\n")).collect();
    let limits = Limits {
        max_lines_per_read: 7,
        ..tiny()
    };
    let doc = open(&dir, body.as_bytes(), limits);
    let lines = doc.read_lines(10, 1000).unwrap();
    assert_eq!(lines.len(), 7);
    assert_eq!(lines[0].number, 10);
    assert_eq!(lines[6].text, "línea 16");
    assert!(doc.read_lines(50, 5).unwrap().is_empty());
    assert_eq!(texts(&doc, 48, 5), ["línea 48", "línea 49"]);
}

#[test]
fn el_indice_compactado_sigue_llevando_a_cada_linea() {
    let dir = TempDir::new().unwrap();
    let body: String = (0..3000)
        .map(|i| format!("{i}:{}\n", "ñ".repeat(i % 23)))
        .collect();
    let limits = Limits {
        max_index_entries: 16,
        ..tiny()
    };
    let doc = open(&dir, body.as_bytes(), limits);
    assert_eq!(doc.line_count(), 3000);
    for i in [0u64, 1, 17, 500, 1499, 2998, 2999] {
        let expected = format!("{i}:{}", "ñ".repeat(i as usize % 23));
        assert_eq!(texts(&doc, i, 1), [expected]);
    }
    let all = texts(&doc, 2000, 1000);
    assert_eq!(all.len(), 1000);
    assert_eq!(all[999], format!("2999:{}", "ñ".repeat(2999 % 23)));
}

#[test]
fn una_linea_gigantesca_se_trunca_y_se_lee_por_tramos() {
    let dir = TempDir::new().unwrap();
    let giant: String = (0..120_000).map(|i| ['a', 'ñ', '€', '😀'][i % 4]).collect();
    let body = format!("antes\n{giant}\ndespués\n");
    let limits = Limits {
        max_line_chars: 100,
        block_size: 4096,
        ..Limits::default()
    };
    let doc = open(&dir, body.as_bytes(), limits);

    let lines = doc.read_lines(0, 10).unwrap();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[1].text.chars().count(), 100);
    assert!(lines[1].truncated);
    assert!(!lines[0].truncated && !lines[2].truncated);
    assert_eq!(lines[2].text, "después");

    let mut rebuilt = lines[1].text.clone();
    let mut next = lines[1].next_offset;
    loop {
        let chunk = doc.read_chunk(next, 7001).unwrap();
        assert!(chunk.text.chars().count() <= 7001);
        rebuilt.push_str(&chunk.text);
        next = chunk.next_offset;
        if chunk.line_end {
            break;
        }
    }
    assert_eq!(rebuilt, giant);
}

#[test]
fn read_chunk_respeta_su_tope_de_caracteres() {
    let dir = TempDir::new().unwrap();
    let limits = Limits {
        max_chunk_chars: 10,
        ..Limits::default()
    };
    let doc = open(&dir, "x".repeat(500).as_bytes(), limits);
    let chunk = doc.read_chunk(0, usize::MAX).unwrap();
    assert_eq!(chunk.text.len(), 10);
    assert!(!chunk.line_end);
    assert_eq!(chunk.next_offset, 10);
}

#[test]
fn read_chunk_en_mitad_de_un_caracter_no_lo_parte() {
    let dir = TempDir::new().unwrap();
    let doc = open(&dir, "a€b\nc".as_bytes(), Limits::default());
    let chunk = doc.read_chunk(2, 10).unwrap();
    assert_eq!(chunk.text, "b");
    assert!(chunk.line_end);
    assert!(doc.read_chunk(9999, 10).unwrap().text.is_empty());
}

#[test]
fn un_caracter_multibyte_en_el_limite_de_bloque_no_se_parte() {
    let dir = TempDir::new().unwrap();
    for pad in 0..8 {
        let line = format!("{}{}", "x".repeat(pad), "ñ€😀".repeat(12));
        let body = format!("{line}\n{line}\n");
        let doc = open(&dir, body.as_bytes(), tiny());
        assert_eq!(
            texts(&doc, 0, 5),
            [line.clone(), line.clone()],
            "relleno {pad}"
        );

        let limits = Limits {
            max_line_chars: 5,
            ..tiny()
        };
        let doc = open(&dir, body.as_bytes(), limits);
        let first = doc.read_lines(0, 1).unwrap().remove(0);
        let mut rebuilt = first.text;
        let mut next = first.next_offset;
        loop {
            let chunk = doc.read_chunk(next, 3).unwrap();
            assert!(!chunk.text.contains('\u{FFFD}'));
            rebuilt.push_str(&chunk.text);
            next = chunk.next_offset;
            if chunk.line_end {
                break;
            }
        }
        assert_eq!(rebuilt, line);
    }
}

#[test]
fn un_par_subrogado_utf16_en_el_limite_de_bloque_no_se_parte() {
    let dir = TempDir::new().unwrap();
    for pad in 0..4 {
        let line = format!("{}{}", "x".repeat(pad), "😀".repeat(20));
        let body = utf16(&format!("{line}\n{line}"), false, true);
        let limits = Limits {
            max_line_chars: 3,
            ..tiny()
        };
        let doc = open(&dir, &body, limits);
        let lines = doc.read_lines(0, 5).unwrap();
        assert_eq!(lines.len(), 2);
        let mut rebuilt = lines[1].text.clone();
        let mut next = lines[1].next_offset;
        loop {
            let chunk = doc.read_chunk(next, 2).unwrap();
            rebuilt.push_str(&chunk.text);
            next = chunk.next_offset;
            if chunk.line_end {
                break;
            }
        }
        assert_eq!(rebuilt, line, "relleno {pad}");
    }
}

#[test]
fn los_caracteres_de_control_se_sustituyen_por_marcadores_visibles() {
    let dir = TempDir::new().unwrap();
    let doc = open(
        &dir,
        b"a\x00b\x1B[31m\tc\x07\x7F\xC2\x85\xE2\x80\xA8z\n",
        Limits::default(),
    );
    assert_eq!(
        texts(&doc, 0, 1),
        ["a\u{2400}b\u{241B}[31m\tc\u{2407}\u{2421}\u{FFFD}\u{2424}z"]
    );
}

#[test]
fn los_bytes_utf8_invalidos_se_muestran_como_caracter_de_sustitucion() {
    let dir = TempDir::new().unwrap();
    let path = file(&dir, "a.txt", b"ok \xFF\xFE \xE2\x82 fin\n");
    let doc = TextDoc::open(&path, Some(TextEncoding::Utf8), tiny()).unwrap();
    index(&doc);
    assert_eq!(texts(&doc, 0, 1), ["ok \u{FFFD}\u{FFFD} \u{FFFD} fin"]);
}

#[test]
fn un_fichero_truncado_mientras_esta_abierto_devuelve_menos_lineas() {
    let dir = TempDir::new().unwrap();
    let body: String = (0..2000).map(|i| format!("línea número {i}\n")).collect();
    let path = file(&dir, "log.txt", body.as_bytes());
    let doc = TextDoc::open(&path, None, tiny()).unwrap();
    index(&doc);
    assert_eq!(doc.line_count(), 2000);

    OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(100)
        .unwrap();

    assert_eq!(doc.line_count(), 2000);
    assert!(doc.read_lines(1500, 20).unwrap().is_empty());
    let head = doc.read_lines(0, 100).unwrap();
    assert!(!head.is_empty() && head.len() < 100);
    assert_eq!(head[0].text, "línea número 0");
    assert!(doc.read_chunk(50_000, 10).unwrap().text.is_empty());
    assert!(doc.locate(30_000).is_ok());
    assert_eq!(
        find_text(&doc, &literal("número 1999"), 0, Direction::Forward),
        None
    );

    let again = index(&doc);
    assert!(again.complete);
    assert_eq!(doc.line_count(), head.len() as u64);

    let hex = HexDoc::open(&path, Limits::default()).unwrap();
    assert!(hex.read_hex(5000, 64).unwrap().is_empty());
}

#[test]
fn un_fichero_que_crece_se_sigue_indexando_desde_donde_quedo() {
    let dir = TempDir::new().unwrap();
    let path = file(&dir, "log.txt", b"uno\ndos");
    let doc = TextDoc::open(&path, None, tiny()).unwrap();
    index(&doc);
    assert_eq!(texts(&doc, 0, 10), ["uno", "dos"]);
    let mut f = OpenOptions::new().append(true).open(&path).unwrap();
    f.write_all(b" y medio\r\ntres\n").unwrap();
    index(&doc);
    assert_eq!(texts(&doc, 0, 10), ["uno", "dos y medio", "tres"]);
}

#[test]
fn la_indexacion_se_cancela_y_se_reanuda() {
    let dir = TempDir::new().unwrap();
    let body: String = (0..500).map(|i| format!("{i}\n")).collect();
    let doc = TextDoc::open(&file(&dir, "a.txt", body.as_bytes()), None, tiny()).unwrap();
    assert_eq!(doc.line_count(), 0);

    let cancel = AtomicBool::new(false);
    let mut steps = 0;
    let result = doc.build_index(&cancel, &mut |p| {
        steps += 1;
        assert!(p.bytes_scanned <= p.bytes_total);
        if steps == 3 {
            cancel.store(true, Ordering::Relaxed);
        }
    });
    assert_eq!(result, Err(ViewError::Cancelled));
    let partial = doc.line_count();
    assert!(partial > 0 && partial < 500);
    assert!(!doc.index_progress().unwrap().complete);
    assert_eq!(texts(&doc, 0, 2), ["0", "1"]);
    assert_eq!(doc.read_lines(0, 1000).unwrap().len() as u64, partial);

    let done = index(&doc);
    assert!(done.complete);
    assert_eq!(done.lines, 500);
    assert_eq!(texts(&doc, 499, 1), ["499"]);
}

#[test]
fn dos_indexaciones_a_la_vez_sobre_el_mismo_documento_se_rechazan() {
    let dir = TempDir::new().unwrap();
    let doc = TextDoc::open(&file(&dir, "a.txt", b"a\nb\nc\n"), None, tiny()).unwrap();
    let mut inner = None;
    doc.build_index(&AtomicBool::new(false), &mut |_| {
        inner.get_or_insert_with(|| doc.build_index(&AtomicBool::new(false), &mut |_| {}));
    })
    .unwrap();
    assert_eq!(inner, Some(Err(ViewError::Busy)));
}

#[test]
fn locate_da_linea_y_columna_en_caracteres() {
    let dir = TempDir::new().unwrap();
    let body = "primera\nañó €x\ntercera\n";
    let doc = open(&dir, body.as_bytes(), tiny());
    let x = body.find('x').unwrap() as u64;
    let pos = doc.locate(x).unwrap().unwrap();
    assert_eq!((pos.line, pos.line_offset, pos.column), (1, 8, Some(5)));
    assert_eq!(doc.locate(0).unwrap().unwrap().line, 0);
    assert_eq!(doc.locate(body.len() as u64).unwrap(), None);

    let limits = Limits {
        max_column_bytes: 2,
        ..tiny()
    };
    let doc = open(&dir, body.as_bytes(), limits);
    assert_eq!(doc.locate(x).unwrap().unwrap().column, None);
}

#[test]
fn el_volcado_hexadecimal_da_filas_con_offset_bytes_y_ascii() {
    let dir = TempDir::new().unwrap();
    let bytes: Vec<u8> = (0..40u8).map(|b| b.wrapping_mul(7)).collect();
    let hex = HexDoc::open(&file(&dir, "a.bin", &bytes), Limits::default()).unwrap();
    assert_eq!(hex.size().unwrap(), 40);
    let rows = hex.read_hex(16, 100).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].offset, 16);
    assert_eq!(rows[0].bytes, &bytes[16..32]);
    assert_eq!(
        rows[0].hex,
        "70 77 7E 85 8C 93 9A A1 A8 AF B6 BD C4 CB D2 D9"
    );
    assert_eq!(rows[0].ascii, "pw~.............");
    assert_eq!(rows[1].offset, 32);
    assert_eq!(rows[1].bytes.len(), 8);
    assert!(hex.read_hex(40, 16).unwrap().is_empty());
}

#[test]
fn read_hex_respeta_el_tope_de_bytes() {
    let dir = TempDir::new().unwrap();
    let limits = Limits {
        max_hex_len: 20,
        hex_row_width: 8,
        ..Limits::default()
    };
    let hex = HexDoc::open(&file(&dir, "a.bin", &[0xAB; 500]), limits).unwrap();
    let rows = hex.read_hex(0, usize::MAX).unwrap();
    assert_eq!(
        rows.iter().map(|r| r.bytes.len()).collect::<Vec<_>>(),
        [8, 8, 4]
    );
}

#[test]
fn la_busqueda_de_texto_va_hacia_delante_y_hacia_atras() {
    let dir = TempDir::new().unwrap();
    let body = "uno perro\ndos gato\ntres perro\ncuatro Perro\n";
    let doc = open(&dir, body.as_bytes(), tiny());
    let pat = literal("perro");

    let first = find_text(&doc, &pat, 0, Direction::Forward).unwrap();
    assert_eq!((first.offset, first.len), (4, 5));
    let pos = first.position.unwrap();
    assert_eq!((pos.line, pos.column), (0, Some(4)));

    let second = find_text(&doc, &pat, first.offset + first.len, Direction::Forward).unwrap();
    assert_eq!(second.position.unwrap().line, 2);
    assert_eq!(
        find_text(&doc, &pat, second.offset + 1, Direction::Forward),
        None
    );

    let back = find_text(&doc, &pat, second.offset, Direction::Backward).unwrap();
    assert_eq!(back.offset, first.offset);
    assert_eq!(
        find_text(&doc, &pat, first.offset, Direction::Backward),
        None
    );
    let last = find_text(&doc, &pat, u64::MAX, Direction::Backward).unwrap();
    assert_eq!(last.offset, second.offset);
}

#[test]
fn la_busqueda_puede_ignorar_mayusculas_tambien_fuera_de_ascii() {
    let dir = TempDir::new().unwrap();
    let doc = open(&dir, "un ÁRBOL y un Perro\n".as_bytes(), tiny());
    let limits = Limits::default();
    let pat = Pattern::text("árbol", false, false, &limits).unwrap();
    assert_eq!(
        find_text(&doc, &pat, 0, Direction::Forward).unwrap().offset,
        3
    );
    let pat = Pattern::text("árbol", false, true, &limits).unwrap();
    assert_eq!(find_text(&doc, &pat, 0, Direction::Forward), None);
}

#[test]
fn un_literal_con_simbolos_de_regex_se_busca_tal_cual() {
    let dir = TempDir::new().unwrap();
    let doc = open(&dir, b"axb a.b (x)\n", tiny());
    assert_eq!(
        find_text(&doc, &literal("a.b"), 0, Direction::Forward)
            .unwrap()
            .offset,
        4
    );
    assert_eq!(
        find_text(&doc, &literal("(x)"), 0, Direction::Forward)
            .unwrap()
            .offset,
        8
    );
}

#[test]
fn la_busqueda_con_regex_respeta_los_comienzos_de_linea() {
    let dir = TempDir::new().unwrap();
    let body = format!("{}error 12\nerror 345\r\nfin", "x".repeat(16));
    let doc = open(&dir, body.as_bytes(), tiny());
    let limits = Limits::default();
    let pat = Pattern::text(r"^error \d+$", true, true, &limits).unwrap();
    let m = find_text(&doc, &pat, 0, Direction::Forward).unwrap();
    assert_eq!((m.offset, m.len), (25, 9));
    assert_eq!(m.position.unwrap().line, 1);
    let back = find_text(&doc, &pat, u64::MAX, Direction::Backward).unwrap();
    assert_eq!(back.offset, 25);
    let empty = Pattern::text("z*", true, true, &limits).unwrap();
    assert_eq!(find_text(&doc, &empty, 0, Direction::Forward), None);
}

#[test]
fn la_busqueda_encuentra_lo_que_cruza_el_limite_de_bloque() {
    let dir = TempDir::new().unwrap();
    for at in 0..40usize {
        let mut body = "-".repeat(200).into_bytes();
        body[at..at + 6].copy_from_slice(b"aguja!");
        body[150 + at..156 + at].copy_from_slice(b"aguja!");
        let doc = open(&dir, &body, tiny());
        let pat = literal("aguja!");
        let fwd = find_text(&doc, &pat, 0, Direction::Forward).unwrap();
        assert_eq!(fwd.offset, at as u64);
        let next = find_text(&doc, &pat, fwd.offset + 1, Direction::Forward).unwrap();
        assert_eq!(next.offset, 150 + at as u64);
        let back = find_text(&doc, &pat, u64::MAX, Direction::Backward).unwrap();
        assert_eq!(back.offset, 150 + at as u64);
        let back = find_text(&doc, &pat, back.offset, Direction::Backward).unwrap();
        assert_eq!(back.offset, at as u64);
    }
}

#[test]
fn la_busqueda_funciona_en_utf16_y_en_codificaciones_de_un_byte() {
    let dir = TempDir::new().unwrap();
    let text = format!(
        "{}\nel niño 😀 come 😀 piña\notra piña\n",
        "relleno ".repeat(5)
    );
    let pat = literal("piña");
    let smile = literal("😀 c");

    let doc = open(&dir, &utf16(&text, false, true), tiny());
    let m = find_text(&doc, &pat, 0, Direction::Forward).unwrap();
    let units = text[..text.find("piña").unwrap()].encode_utf16().count() as u64;
    assert_eq!((m.offset, m.len), (2 + units * 2, 8));
    let pos = m.position.unwrap();
    assert_eq!((pos.line, pos.column), (1, Some(17)));
    assert_eq!(doc.read_chunk(m.offset, 4).unwrap().text, "piña");
    let last = find_text(&doc, &pat, u64::MAX, Direction::Backward).unwrap();
    assert_eq!(last.position.unwrap().line, 2);
    let s = find_text(&doc, &smile, 0, Direction::Forward).unwrap();
    assert_eq!(doc.read_chunk(s.offset, 3).unwrap().text, "😀 c");
    assert_eq!(s.len, 8);
    let s = find_text(&doc, &smile, u64::MAX, Direction::Backward).unwrap();
    assert_eq!(doc.read_chunk(s.offset, 3).unwrap().text, "😀 c");

    let latin: Vec<u8> = "abc\nel ni\u{F1}o come pi\u{F1}a\n"
        .chars()
        .map(|c| c as u8)
        .collect();
    let doc = open(&dir, &latin, tiny());
    assert_eq!(doc.encoding(), TextEncoding::Windows1252);
    let m = find_text(&doc, &pat, 0, Direction::Forward).unwrap();
    assert_eq!((m.offset, m.len), (17, 4));
    assert_eq!(m.position.unwrap().column, Some(13));
    let m = find_text(&doc, &pat, u64::MAX, Direction::Backward).unwrap();
    assert_eq!(m.offset, 17);
}

#[test]
fn la_busqueda_hexadecimal_acepta_bytes_y_texto() {
    let dir = TempDir::new().unwrap();
    let mut bytes = vec![0u8; 300];
    bytes[14..18].copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
    bytes[200..204].copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
    bytes[100..104].copy_from_slice(b"Hola");
    let hex = HexDoc::open(&file(&dir, "a.bin", &bytes), tiny()).unwrap();
    let limits = Limits::default();
    let go = |p: &Pattern, from, dir| {
        hex.search(p, from, dir, &AtomicBool::new(false), &mut |_| {})
            .unwrap()
    };

    let pat = Pattern::hex("DE AD be ef", &limits).unwrap();
    assert_eq!(
        go(&pat, 0, Direction::Forward),
        Some(HexMatch { offset: 14, len: 4 })
    );
    assert_eq!(
        go(&pat, 15, Direction::Forward),
        Some(HexMatch {
            offset: 200,
            len: 4
        })
    );
    assert_eq!(go(&pat, 201, Direction::Forward), None);
    assert_eq!(
        go(&pat, 200, Direction::Backward),
        Some(HexMatch { offset: 14, len: 4 })
    );
    assert_eq!(go(&pat, 14, Direction::Backward), None);

    let text = Pattern::text("hOLA", false, false, &limits).unwrap();
    assert_eq!(
        go(&text, 0, Direction::Forward),
        Some(HexMatch {
            offset: 100,
            len: 4
        })
    );
    let zeros = Pattern::bytes(&[0xEF, 0x00, 0x00], &limits).unwrap();
    assert_eq!(
        go(&zeros, 0, Direction::Forward).map(|m| m.offset),
        Some(17)
    );
}

#[test]
fn los_patrones_invalidos_o_demasiado_grandes_se_rechazan() {
    let limits = Limits::default();
    let code = |r: Result<Pattern, ViewError>| r.err().map(|e| e.code());
    assert_eq!(
        code(Pattern::text("", false, true, &limits)).as_deref(),
        Some("invalid_pattern")
    );
    assert_eq!(
        code(Pattern::text("(a", true, true, &limits)).as_deref(),
        Some("invalid_pattern")
    );
    assert!(Pattern::text("(a", false, true, &limits).is_ok());
    let long = "a".repeat(limits.max_pattern_len + 1);
    assert_eq!(
        code(Pattern::text(&long, false, true, &limits)).as_deref(),
        Some("pattern_too_large")
    );
    let huge = r"\pL{900}\pL{900}";
    assert_eq!(
        code(Pattern::text(huge, true, false, &limits)).as_deref(),
        Some("pattern_too_large")
    );
    for bad in ["", "D", "DE A", "XY", "0xDE"] {
        assert_eq!(
            code(Pattern::hex(bad, &limits)).as_deref(),
            Some("invalid_pattern"),
            "{bad}"
        );
    }
    assert_eq!(parse_hex("de AD\tbeef\n"), Ok(vec![0xDE, 0xAD, 0xBE, 0xEF]));
}

#[test]
fn la_busqueda_se_cancela_e_informa_del_progreso() {
    let dir = TempDir::new().unwrap();
    let doc = open(&dir, "nada por aquí\n".repeat(200).as_bytes(), tiny());
    let pat = literal("no está");

    let mut seen = Vec::new();
    let none = doc
        .search(
            &pat,
            0,
            Direction::Forward,
            &AtomicBool::new(false),
            &mut |p| seen.push(*p),
        )
        .unwrap();
    assert_eq!(none, None);
    assert!(seen.len() > 10);
    assert!(
        seen.windows(2)
            .all(|w| w[0].bytes_scanned < w[1].bytes_scanned)
    );
    assert!(seen.iter().all(|p| p.bytes_scanned <= p.bytes_total + 16));

    for dir in [Direction::Forward, Direction::Backward] {
        let cancel = AtomicBool::new(false);
        let mut steps = 0;
        let result = doc.search(&pat, 1000, dir, &cancel, &mut |_| {
            steps += 1;
            cancel.store(true, Ordering::Relaxed);
        });
        assert_eq!(result, Err(ViewError::Cancelled));
        assert_eq!(steps, 1);
    }
}

fn kind_of(dir: &TempDir, bytes: &[u8]) -> (FileKind, &'static str) {
    let d = detect(&file(dir, "sin_extension", bytes), &Limits::default()).unwrap();
    assert_eq!(d.size, bytes.len() as u64);
    (d.kind, d.mime)
}

fn padded(sig: &[u8]) -> Vec<u8> {
    let mut v = sig.to_vec();
    v.resize(sig.len().max(64), 0);
    v
}

#[test]
fn el_tipo_se_detecta_por_la_firma() {
    let dir = TempDir::new().unwrap();
    let mut bmp = padded(b"BM");
    bmp[14] = 40;
    let mut ico = padded(&[0, 0, 1, 0, 1, 0, 16, 16]);
    ico[18] = 22;
    let mut tar = vec![0u8; 512];
    tar[..5].copy_from_slice(b"hola\0");
    tar[257..262].copy_from_slice(b"ustar");
    let cases: Vec<(Vec<u8>, FileKind, &str)> = vec![
        (
            padded(b"\x89PNG\r\n\x1a\n"),
            FileKind::Image(ImageFormat::Png),
            "image/png",
        ),
        (
            padded(&[0xFF, 0xD8, 0xFF, 0xE0]),
            FileKind::Image(ImageFormat::Jpeg),
            "image/jpeg",
        ),
        (
            padded(b"GIF89a"),
            FileKind::Image(ImageFormat::Gif),
            "image/gif",
        ),
        (
            padded(b"RIFF\x10\0\0\0WEBPVP8 "),
            FileKind::Image(ImageFormat::WebP),
            "image/webp",
        ),
        (bmp, FileKind::Image(ImageFormat::Bmp), "image/bmp"),
        (ico, FileKind::Image(ImageFormat::Ico), "image/x-icon"),
        (padded(b"%PDF-1.7\n"), FileKind::Pdf, "application/pdf"),
        (
            padded(b"RIFF\x10\0\0\0WAVEfmt "),
            FileKind::Audio,
            "audio/wav",
        ),
        (padded(b"ID3\x04\0"), FileKind::Audio, "audio/mpeg"),
        (
            padded(&[0xFF, 0xFB, 0x90, 0x64]),
            FileKind::Audio,
            "audio/mpeg",
        ),
        (padded(b"fLaC"), FileKind::Audio, "audio/flac"),
        (padded(b"OggS\0\x02"), FileKind::Audio, "audio/ogg"),
        (padded(b"\0\0\0\x20ftypM4A "), FileKind::Audio, "audio/mp4"),
        (padded(b"\0\0\0\x20ftypisom"), FileKind::Video, "video/mp4"),
        (
            padded(b"RIFF\x10\0\0\0AVI LIST"),
            FileKind::Video,
            "video/x-msvideo",
        ),
        (
            padded(b"\x1A\x45\xDF\xA3\x9FB\x86\x81\x01B\x82\x84webm"),
            FileKind::Video,
            "video/webm",
        ),
        (
            padded(b"\x1A\x45\xDF\xA3"),
            FileKind::Video,
            "video/x-matroska",
        ),
        (padded(b"PK\x03\x04"), FileKind::Archive, "application/zip"),
        (
            padded(&[0x1F, 0x8B, 8]),
            FileKind::Archive,
            "application/gzip",
        ),
        (
            padded(b"7z\xBC\xAF\x27\x1C"),
            FileKind::Archive,
            "application/x-7z-compressed",
        ),
        (
            padded(b"Rar!\x1A\x07\x01\0"),
            FileKind::Archive,
            "application/vnd.rar",
        ),
        (padded(b"\xFD7zXZ\0"), FileKind::Archive, "application/x-xz"),
        (padded(b"BZh9"), FileKind::Archive, "application/x-bzip2"),
        (
            padded(&[0x28, 0xB5, 0x2F, 0xFD]),
            FileKind::Archive,
            "application/zstd",
        ),
        (tar, FileKind::Archive, "application/x-tar"),
        (
            padded(&[0x7F, b'E', b'L', b'F', 2, 1, 1]),
            FileKind::Binary,
            "application/octet-stream",
        ),
        (vec![], FileKind::Empty, "application/x-empty"),
    ];
    for (bytes, kind, mime) in cases {
        assert_eq!(
            kind_of(&dir, &bytes),
            (kind, mime),
            "{:?}",
            &bytes[..bytes.len().min(12)]
        );
    }
}

#[test]
fn el_texto_se_detecta_con_su_codificacion_y_sus_finales_de_linea() {
    let dir = TempDir::new().unwrap();
    let text = |encoding, bom, line_ending| FileKind::Text {
        encoding,
        bom,
        line_ending,
    };
    assert_eq!(
        kind_of(&dir, "hola\r\nmundo ñ\r\n".as_bytes()),
        (
            text(TextEncoding::Utf8, false, LineEnding::CrLf),
            "text/plain"
        )
    );
    assert_eq!(
        kind_of(&dir, &utf16("hola\nmundo\n", true, true)).0,
        text(TextEncoding::Utf16Be, true, LineEnding::Lf)
    );
    assert_eq!(
        kind_of(&dir, &utf16("hola\nmundo\n", false, false)).0,
        text(TextEncoding::Utf16Le, false, LineEnding::Lf)
    );
    assert_eq!(
        kind_of(&dir, b"BMW y caf\xE9").0,
        text(TextEncoding::Windows1252, false, LineEnding::None)
    );
    assert_eq!(
        kind_of(&dir, b"\x1B[1mcolor\x1B[0m\n").0,
        text(TextEncoding::Utf8, false, LineEnding::Lf)
    );
}

#[test]
fn los_datos_sin_firma_que_no_son_texto_son_binarios() {
    let dir = TempDir::new().unwrap();
    assert_eq!(kind_of(&dir, b"texto con un \0 nulo").0, FileKind::Binary);
    let noise: Vec<u8> = (1..=255u8).cycle().take(4000).collect();
    assert_eq!(kind_of(&dir, &noise).0, FileKind::Binary);
    let ints: Vec<u8> = (0..400u16)
        .flat_map(|i| (i % 7 + 1).to_le_bytes())
        .collect();
    assert_eq!(kind_of(&dir, &ints).0, FileKind::Binary);
}

#[test]
fn un_svg_es_texto_y_nunca_imagen() {
    let dir = TempDir::new().unwrap();
    let svg = br#"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg" onload="alert(1)"><script>alert(2)</script></svg>"#;
    let path = file(&dir, "dibujo.svg", svg);
    let d = detect(&path, &Limits::default()).unwrap();
    assert!(matches!(
        d.kind,
        FileKind::Text {
            encoding: TextEncoding::Utf8,
            ..
        }
    ));
    assert_eq!(d.mime, "text/plain");
    assert_eq!(
        image_info(&path, &Limits::default()),
        Err(ViewError::UnsupportedImage)
    );
    assert_eq!(
        thumbnail(&path, 64, &Limits::default()),
        Err(ViewError::UnsupportedImage)
    );
}

#[test]
fn lo_que_no_es_un_fichero_normal_se_rechaza() {
    let dir = TempDir::new().unwrap();
    let limits = Limits::default();
    assert_eq!(detect(dir.path(), &limits).err(), Some(ViewError::NotAFile));
    assert!(matches!(
        TextDoc::open(dir.path(), None, limits.clone()),
        Err(ViewError::NotAFile)
    ));
    assert!(matches!(
        HexDoc::open(dir.path(), limits.clone()),
        Err(ViewError::NotAFile)
    ));
    let missing = dir.path().join("no_existe");
    assert_eq!(detect(&missing, &limits).err(), Some(ViewError::NotFound));
    assert_eq!(
        image_info(&missing, &limits)
            .err()
            .map(|e| e.code())
            .as_deref(),
        Some("not_found")
    );
}

fn encoded(format: image::ImageFormat, width: u32, height: u32) -> Vec<u8> {
    let img = image::RgbaImage::from_fn(width, height, |x, y| {
        image::Rgba([(x * 255 / width) as u8, (y * 255 / height) as u8, 128, 255])
    });
    let img = image::DynamicImage::ImageRgba8(img);
    let img = if format == image::ImageFormat::Jpeg {
        img.to_rgb8().into()
    } else {
        img
    };
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, format).unwrap();
    out.into_inner()
}

fn png(width: u32, height: u32) -> Vec<u8> {
    encoded(image::ImageFormat::Png, width, height)
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (!(crc & 1)).wrapping_add(1));
        }
    }
    !crc
}

/// PNG válido en todo salvo en que su cabecera declara otras dimensiones.
fn png_declaring(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = png(4, 4);
    bytes[16..20].copy_from_slice(&width.to_be_bytes());
    bytes[20..24].copy_from_slice(&height.to_be_bytes());
    let crc = crc32(&bytes[12..29]);
    bytes[29..33].copy_from_slice(&crc.to_be_bytes());
    bytes
}

#[test]
fn image_info_lee_las_dimensiones_de_la_cabecera() {
    let dir = TempDir::new().unwrap();
    let path = file(&dir, "foto.dat", &png(120, 45));
    let info = image_info(&path, &Limits::default()).unwrap();
    assert_eq!(
        info,
        ImageInfo {
            width: 120,
            height: 45,
            format: ImageFormat::Png
        }
    );
}

#[test]
fn cada_formato_admitido_da_dimensiones_y_miniatura() {
    let dir = TempDir::new().unwrap();
    let limits = Limits::default();
    let formats = [
        (image::ImageFormat::Png, ImageFormat::Png),
        (image::ImageFormat::Jpeg, ImageFormat::Jpeg),
        (image::ImageFormat::Gif, ImageFormat::Gif),
        (image::ImageFormat::WebP, ImageFormat::WebP),
        (image::ImageFormat::Bmp, ImageFormat::Bmp),
        (image::ImageFormat::Ico, ImageFormat::Ico),
    ];
    for (codec, format) in formats {
        let path = file(&dir, "imagen", &encoded(codec, 96, 48));
        let d = detect(&path, &limits).unwrap();
        assert_eq!((d.kind, d.mime), (FileKind::Image(format), format.mime()));
        let info = image_info(&path, &limits).unwrap();
        assert_eq!(
            info,
            ImageInfo {
                width: 96,
                height: 48,
                format
            }
        );
        let thumb = image::load_from_memory(&thumbnail(&path, 32, &limits).unwrap()).unwrap();
        assert_eq!((thumb.width(), thumb.height()), (32, 16), "{format:?}");
    }
}

#[test]
fn una_miniatura_cabe_en_el_tamano_pedido_y_conserva_la_proporcion() {
    let dir = TempDir::new().unwrap();
    let path = file(&dir, "foto.png", &png(200, 100));
    let limits = Limits::default();

    let thumb = thumbnail(&path, 50, &limits).unwrap();
    assert!(thumb.starts_with(b"\x89PNG\r\n\x1a\n"));
    let decoded = image::load_from_memory(&thumb).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (50, 25));

    let same = image::load_from_memory(&thumbnail(&path, 4000, &limits).unwrap()).unwrap();
    assert_eq!((same.width(), same.height()), (200, 100));

    let capped = Limits {
        max_thumbnail_px: 20,
        ..Limits::default()
    };
    let small = image::load_from_memory(&thumbnail(&path, 4000, &capped).unwrap()).unwrap();
    assert_eq!((small.width(), small.height()), (20, 10));
}

#[test]
fn el_visor_recibe_una_copia_con_las_dimensiones_del_original_y_su_propio_tope() {
    let dir = TempDir::new().unwrap();
    let path = file(&dir, "foto.png", &png(200, 100));
    let pic = picture(&path, 50, &Limits::default()).unwrap();
    assert_eq!((pic.info.width, pic.info.height, pic.width, pic.height), (200, 100, 50, 25));
    let capped = Limits {
        max_view_px: 40,
        max_thumbnail_px: 10,
        ..Limits::default()
    };
    let pic = picture(&path, 4000, &capped).unwrap();
    assert_eq!((pic.width, pic.height), (40, 20), "el visor usa su tope, no el de las miniaturas");
}

#[test]
fn la_orientacion_exif_de_una_foto_se_aplica() {
    use image::ImageEncoder;
    let dir = TempDir::new().unwrap();
    let tiff: Vec<u8> = [
        &b"MM\0*\0\0\0\x08"[..],
        &[0, 1, 0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0, 0, 0, 0, 0],
    ]
    .concat();
    let mut bytes = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new(&mut bytes);
    enc.set_exif_metadata(tiff).unwrap();
    let img = image::RgbImage::from_pixel(60, 20, image::Rgb([10, 200, 10]));
    enc.write_image(&img, 60, 20, image::ExtendedColorType::Rgb8).unwrap();
    let path = file(&dir, "girada.jpg", &bytes);

    let pic = picture(&path, 4000, &Limits::default()).unwrap();
    assert_eq!((pic.info.width, pic.info.height), (20, 60));
    assert_eq!((pic.width, pic.height), (20, 60));
    let thumb = image::load_from_memory(&thumbnail(&path, 30, &Limits::default()).unwrap()).unwrap();
    assert_eq!((thumb.width(), thumb.height()), (10, 30));
}

#[test]
fn una_imagen_con_dimensiones_declaradas_enormes_se_rechaza_sin_decodificar() {
    let dir = TempDir::new().unwrap();
    let limits = Limits::default();
    let bomb = file(&dir, "bomba.png", &png_declaring(100_000, 100_000));
    assert_eq!(image_info(&bomb, &limits), Err(ViewError::ImageTooLarge));
    assert_eq!(thumbnail(&bomb, 64, &limits), Err(ViewError::ImageTooLarge));

    let wide = file(&dir, "ancha.png", &png_declaring(10_000, 10_000));
    assert_eq!(image_info(&wide, &limits), Err(ViewError::ImageTooLarge));
    let strict = Limits {
        max_image_dimension: 100,
        ..Limits::default()
    };
    let ok = file(&dir, "normal.png", &png(120, 45));
    assert_eq!(thumbnail(&ok, 64, &strict), Err(ViewError::ImageTooLarge));

    let mut bmp = encoded(image::ImageFormat::Bmp, 4, 4);
    bmp[18..22].copy_from_slice(&30_000i32.to_le_bytes());
    bmp[22..26].copy_from_slice(&30_000i32.to_le_bytes());
    let bmp = file(&dir, "bomba.bmp", &bmp);
    assert_eq!(image_info(&bmp, &limits), Err(ViewError::ImageTooLarge));
    assert_eq!(thumbnail(&bmp, 64, &limits), Err(ViewError::ImageTooLarge));
}

#[test]
fn una_imagen_corrupta_da_error_y_no_falla() {
    let dir = TempDir::new().unwrap();
    let limits = Limits::default();
    let mut bytes = png(64, 64);
    bytes.truncate(60);
    let path = file(&dir, "rota.png", &bytes);
    assert_eq!(image_info(&path, &limits).map(|i| i.width), Ok(64));
    assert_eq!(thumbnail(&path, 32, &limits), Err(ViewError::InvalidImage));
    let lying = file(&dir, "falsa.png", &png_declaring(3000, 3000));
    assert_eq!(thumbnail(&lying, 32, &limits), Err(ViewError::InvalidImage));
    let stub = file(&dir, "cabecera.jpg", &[0xFF, 0xD8, 0xFF, 0xE0, 0, 16]);
    assert_eq!(image_info(&stub, &limits), Err(ViewError::InvalidImage));
}

/// Fichero de ~300 MB: indexa sin cargarlo y lee por el principio, el medio y el final.
#[test]
#[ignore = "genera un fichero de 300 MB; lanzar con --release -- --ignored"]
fn un_fichero_de_300_mb_se_indexa_y_se_lee_por_paginas() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("grande.log");
    let mut out = std::io::BufWriter::new(fs::File::create(&path).unwrap());
    let total: u64 = 4_000_000;
    for i in 0..total {
        writeln!(
            out,
            "{i:09} registro de prueba con algo de texto para ocupar sitio y una ñ final"
        )
        .unwrap();
    }
    out.into_inner().unwrap().sync_all().unwrap();
    assert!(fs::metadata(&path).unwrap().len() > 300 * 1024 * 1024);

    let doc = TextDoc::open(&path, None, Limits::default()).unwrap();
    assert_eq!(index(&doc).lines, total);
    for first in [0, total / 2, total - 3] {
        let lines = doc.read_lines(first, 3).unwrap();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].text.starts_with(&format!("{first:09} registro")));
    }
    let pat = literal("003999999 registro");
    let m = find_text(&doc, &pat, 0, Direction::Forward).unwrap();
    assert_eq!(m.position.unwrap().line, 3_999_999);
    let m = find_text(
        &doc,
        &literal("000000001 registro"),
        u64::MAX,
        Direction::Backward,
    )
    .unwrap();
    assert_eq!(m.position.unwrap().line, 1);
}

/// Fichero disperso de 5 GiB: una línea de varios GB entre dos líneas normales.
#[test]
#[ignore = "recorre un fichero disperso de 5 GiB; lanzar con --release -- --ignored"]
fn un_fichero_disperso_de_varios_gb_no_agota_la_memoria() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("disperso.bin");
    let size: u64 = 5 << 30;
    let mut f = fs::File::create(&path).unwrap();
    f.write_all(b"primera\n").unwrap();
    f.set_len(size).unwrap();
    f.seek(SeekFrom::End(-12)).unwrap();
    f.write_all(b"\npenultima\nz").unwrap();
    drop(f);

    let doc = TextDoc::open(&path, Some(TextEncoding::Utf8), Limits::default()).unwrap();
    let done = index(&doc);
    assert_eq!((done.lines, done.bytes_scanned), (4, size));
    let lines = doc.read_lines(0, 10).unwrap();
    assert_eq!(lines.len(), 4);
    assert!(lines[1].truncated);
    assert_eq!(
        lines[1].text.chars().count(),
        Limits::default().max_line_chars
    );
    assert_eq!(
        (lines[2].text.as_str(), lines[3].text.as_str()),
        ("penultima", "z")
    );
    let m = find_text(&doc, &literal("penultima"), 0, Direction::Forward).unwrap();
    assert_eq!(m.offset, size - 11);
    let pos = m.position.unwrap();
    assert_eq!((pos.line, pos.column), (2, Some(0)));
    let hex = HexDoc::open(&path, Limits::default()).unwrap();
    assert_eq!(
        hex.read_hex(size - 16, 64).unwrap()[0].ascii,
        ".....penultima.z"
    );
}

#[test]
fn el_texto_entero_se_lee_sin_bom_y_avisa_si_se_corta() {
    let dir = TempDir::new().unwrap();
    let doc = open(&dir, b"\xEF\xBB\xBFuno\ndos\n", Limits::default());
    assert_eq!(doc.read_all(1024).unwrap(), ("uno\ndos\n".to_owned(), false));
    assert_eq!(doc.read_all(3).unwrap(), ("uno".to_owned(), true));
    let wide = open(&dir, b"\xFF\xFEa\x00b\x00", Limits::default());
    assert_eq!(wide.read_all(3).unwrap(), ("a".to_owned(), true));
}

#[test]
fn el_markdown_no_deja_pasar_html_ni_enlaces_peligrosos() {
    let html = markdown_html("# Hola\n\n<script>alert(1)</script>\n\n[a](javascript:alert(1)) [b](https://x.org) ![foto](http://x/y.png)\n\n```mermaid\ngraph TD; A-->B\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n");
    assert!(html.contains("<h1>Hola</h1>"));
    assert!(!html.contains("<script"));
    assert!(html.contains("&lt;script&gt;"));
    assert!(html.contains(r#"<a href="">a</a>"#));
    assert!(html.contains(r#"<a href="https://x.org">b</a>"#));
    assert!(!html.contains("<img"));
    assert!(html.contains("<em>foto</em>"));
    assert!(html.contains(r#"<code class="language-mermaid">"#));
    assert!(html.contains("A--&gt;B"));
    assert!(html.contains("<table>"));
}
