// Graba qué texto saca `chat/extract.ts` de archivos chicos, armados acá: {name, mime, file, kind, text}.
//
//   TZ=UTC node parity/vectors/extract.mjs > crates/kravn-gateway/tests/fixtures/text/extract.json
import { deflateSync } from 'node:zlib';
import JSZip from 'jszip';
import * as XLSX from 'xlsx';
import { extractText } from '../../apps/gateway/dist/chat/extract.js';

const cases = [];
const add = async (name, file, mime = '') => {
  const buf = Buffer.from(file);
  const got = await extractText(name, mime, buf);
  cases.push({ name, mime, file: buf.toString('base64'), ...got });
};
const zip = (parts) => {
  const z = new JSZip();
  for (const [name, text] of Object.entries(parts)) z.file(name, text, { date: new Date(0), createFolders: false });
  return z.generateAsync({ type: 'nodebuffer', compression: 'DEFLATE' });
};

// ── Word ──
const NS = 'xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:v="urn:schemas-microsoft-com:vml" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"';
const REL = 'http://schemas.openxmlformats.org/officeDocument/2006/relationships';
const rels = (list) => `<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">${list.map(([id, type, target, mode]) => `<Relationship Id="${id}" Type="${REL}/${type}" Target="${target}"${mode ? ' TargetMode="External"' : ''}/>`).join('')}</Relationships>`;
const docx = (body, more = {}) => zip({
  '[Content_Types].xml': '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>',
  '_rels/.rels': rels([['rId1', 'officeDocument', 'word/document.xml']]),
  'word/document.xml': `<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document ${NS}><w:body>${body}<w:sectPr/></w:body></w:document>`,
  'word/_rels/document.xml.rels': rels([['s', 'styles', 'styles.xml'], ['n', 'numbering', 'numbering.xml'], ['f', 'footnotes', 'footnotes.xml'], ['e', 'endnotes', 'endnotes.xml'], ['c', 'comments', 'comments.xml'], ['i', 'image', 'media/i.png'], ['a', 'hyperlink', 'https://a.com/x?a=1&amp;b=2', true]]),
  'word/media/i.png': Buffer.from('iVBORw0KGgo=', 'base64'),
  'word/styles.xml': `<w:styles ${NS}>${[1, 2, 3, 7].map((n) => `<w:style w:type="paragraph" w:styleId="H${n}"><w:name w:val="heading ${n}"/></w:style>`).join('')}<w:style w:type="paragraph" w:styleId="T"><w:name w:val="Title"/></w:style><w:style w:type="paragraph" w:styleId="Q"><w:name w:val="Quote"/></w:style><w:style w:type="paragraph" w:styleId="LP"><w:name w:val="List Paragraph"/></w:style><w:style w:type="paragraph" w:styleId="LB"><w:name w:val="List Bullet"/><w:pPr><w:numPr><w:numId w:val="1"/></w:numPr></w:pPr></w:style><w:style w:type="character" w:styleId="S"><w:name w:val="Strong"/></w:style><w:style w:type="table" w:styleId="TG"><w:name w:val="Table Grid"/></w:style></w:styles>`,
  'word/numbering.xml': `<w:numbering ${NS}><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:numFmt w:val="bullet"/></w:lvl><w:lvl w:ilvl="1"><w:numFmt w:val="decimal"/></w:lvl><w:lvl w:ilvl="2"><w:numFmt w:val="bullet"/><w:pStyle w:val="LB"/></w:lvl></w:abstractNum><w:abstractNum w:abstractNumId="1"><w:lvl w:ilvl="0"><w:numFmt w:val="decimal"/></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num><w:num w:numId="2"><w:abstractNumId w:val="1"/></w:num></w:numbering>`,
  'word/footnotes.xml': `<w:footnotes ${NS}><w:footnote w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:footnote><w:footnote w:id="2"><w:p><w:r><w:t>La nota.</w:t></w:r></w:p></w:footnote></w:footnotes>`,
  'word/endnotes.xml': `<w:endnotes ${NS}><w:endnote w:id="2"><w:p><w:r><w:t>Al final.</w:t></w:r></w:p></w:endnote></w:endnotes>`,
  'word/comments.xml': `<w:comments ${NS}><w:comment w:id="0" w:author="Ana" w:initials="A"><w:p><w:r><w:t>Un comentario.</w:t></w:r></w:p></w:comment></w:comments>`,
  ...more,
});
const t = (text) => `<w:t xml:space="preserve">${text}</w:t>`;
const r = (text, props = '') => `<w:r>${props && `<w:rPr>${props}</w:rPr>`}${t(text)}</w:r>`;
const p = (inside, props = '') => `<w:p>${props && `<w:pPr>${props}</w:pPr>`}${inside}</w:p>`;
const style = (id) => `<w:pStyle w:val="${id}"/>`;
const list = (num, level = 0) => `<w:numPr><w:ilvl w:val="${level}"/><w:numId w:val="${num}"/></w:numPr>`;
const cell = (inside, props = '') => `<w:tc>${props && `<w:tcPr>${props}</w:tcPr>`}${inside}</w:tc>`;
const row = (...cells) => `<w:tr>${cells.join('')}</w:tr>`;
const table = (...rows) => `<w:tbl><w:tblPr><w:tblStyle w:val="TG"/></w:tblPr>${rows.join('')}</w:tbl>`;
const field = (code, text) => `<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> ${code} </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r>${r(text)}<w:r><w:fldChar w:fldCharType="end"/></w:r>`;
const image = '<w:r><w:drawing><wp:inline><wp:docPr id="1" name="i" descr="foto"/><a:graphic><a:graphicData><pic:pic><pic:blipFill><a:blip r:embed="i"/></pic:blipFill></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>';

const word = {
  títulos: p(r('Informe'), style('T')) + p(r('Uno'), style('H1')) + p(r('Dos'), style('H2')) + p(r('Tres'), style('H3')) + p(r('Siete'), style('H7')) + p(r('normal')) + p(r('una cita'), style('Q')) + p(r('sin estilo'), style('Nada')),
  letra: p(r('a ') + r('negrita', '<w:b/>') + r(' y ', '<w:b w:val="0"/>') + r('cursiva', '<w:i/>') + r(' ambas', '<w:b/><w:i/>') + r(' sub', '<w:u w:val="single"/>') + r('tachada', '<w:strike/>') + r('2', '<w:vertAlign w:val="superscript"/>') + r('fuerte', '<w:rStyle w:val="S"/>') + r('mayúsculas', '<w:caps/>')) + p(r('ne', '<w:b/>') + r('gri', '<w:b/>') + r('ta', '<w:b w:val="true"/>')),
  espacios: p('<w:r><w:t>sin  preservar </w:t></w:r>' + r(' con ') + '<w:r><w:tab/><w:t>tab</w:t><w:br/><w:t>otra línea</w:t><w:br w:type="page"/><w:t>otra hoja</w:t><w:noBreakHyphen/><w:softHyphen/><w:t>x</w:t></w:r>') + p('') + p('') + p(r('&lt;b&gt; &amp; 3 &#60; 4 😀 日本')),
  listas: p(r('uno'), style('LP') + list(1)) + p(r('uno a'), list(1, 1)) + p(r('uno b'), list(1, 1)) + p(r('uno b i'), list(1, 2)) + p(r('dos'), list(1)) + p(r('fin')) + p(r('1º'), list(2)) + p(r('2º'), list(2)) + p(r('por estilo'), style('LB')) + p(r('salteada'), list(1, 2)) + p(r('sin lista'), list(0)) + p(r('no existe'), list(9)),
  tabla: table(row(cell(p(r('A', '<w:b/>'))), cell(p(r('B')))), row(cell(p(r('1')) + p(r('dos párrafos'))), cell(p(r('x|y')))), row(cell(p(r('ancha')), '<w:gridSpan w:val="2"/>'))) + p(r('después')),
  'tabla con títulos': table('<w:tr><w:trPr><w:tblHeader/></w:trPr>' + cell(p(r('A'))) + cell(p(r('B'))) + '</w:tr>', row(cell(p(r('alta')), '<w:vMerge w:val="restart"/>'), cell(p(r('1')))), row(cell(p(''), '<w:vMerge/>'), cell(p(r('2')))), row(cell(table(row(cell(p(r('adentro')))))), cell(p(r('3'), list(1))))),
  enlaces: p(`<w:hyperlink r:id="a">${r('un ')}${r('enlace', '<w:b/>')}</w:hyperlink>` + r(' ') + `<w:hyperlink w:anchor="z">${r('interno')}</w:hyperlink>` + r(' ') + field('HYPERLINK "https://b.com/"', 'por campo') + r(' ') + field('PAGE', '7') + `<w:bookmarkStart w:id="0" w:name="z"/>${r('marca')}<w:bookmarkEnd w:id="0"/>`),
  notas: p(r('Texto') + '<w:r><w:footnoteReference w:id="2"/></w:r>' + r(' sigue') + '<w:r><w:endnoteReference w:id="2"/></w:r><w:commentRangeStart w:id="0"/>' + r(' comentado') + '<w:commentRangeEnd w:id="0"/><w:r><w:commentReference w:id="0"/></w:r>'),
  cambios: p(r('queda ') + `<w:ins w:id="1">${r('agregado')}</w:ins><w:del w:id="2"><w:r><w:delText>borrado</w:delText></w:r></w:del>`) + `<w:p><w:pPr><w:rPr><w:del w:id="3"/></w:rPr></w:pPr>${r('une con ')}</w:p>` + p(r('la que sigue')) + p(`<w:smartTag>${r('etiqueta')}</w:smartTag><w:sdt><w:sdtPr/><w:sdtContent>${r(' control')}</w:sdtContent></w:sdt>`) + `<w:sdt><w:sdtContent>${p(r('bloque'))}</w:sdtContent></w:sdt>`,
  imágenes: p(r('antes') + image + r('después')) + p(image) + p(`<w:r><mc:AlternateContent><mc:Choice Requires="wps"><w:drawing><wp:inline><wps:txbx><w:txbxContent>${p(r('cuadro nuevo'))}</w:txbxContent></wps:txbx></wp:inline></w:drawing></mc:Choice><mc:Fallback><w:pict><v:shape><v:textbox><w:txbxContent>${p(r('cuadro viejo'))}</w:txbxContent></v:textbox></v:shape></w:pict></mc:Fallback></mc:AlternateContent></w:r>`),
  vacío: '',
};
for (const [name, body] of Object.entries(word)) await add(`${name}.docx`, await docx(body));
await add('sin partes.docx', await zip({ '_rels/.rels': rels([['rId1', 'officeDocument', '/word/otro.xml']]), 'word/otro.xml': `<x:document xmlns:x="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><x:body><x:p><x:r><x:t>otro prefijo</x:t></x:r></x:p></x:body></x:document>` }));
await add('adjunto', await docx(p(r('por su tipo'))), 'application/vnd.openxmlformats-officedocument.wordprocessingml.document');

// ── Planillas ──
const book = () => {
  const sheet = {};
  const put = (at, v, z, type) => { sheet[at] = { t: type ?? (typeof v === 'number' ? 'n' : typeof v === 'boolean' ? 'b' : 's'), v, ...(z && { z }) }; };
  put('A1', 'Id'); put('B1', 'a "b", c'); put('C1', ' con\nlínea '); put('A2', 46031.5, 'm/d/yy'); put('B2', 1234.5, '#,##0.00'); put('C2', 0.256, '0%'); put('D2', 0.1 + 0.2); put('E2', true); put('F2', 46031.75, 'dd/mm/yyyy hh:mm'); put('G2', 0x2a, undefined, 'e');
  put('A5', -3, '"$"#,##0.00;[Red]("$"#,##0.00)'); put('A6', 'x', '@'); put('B6', 12345678901234); put('C6', 1e-9); put('D6', 0.5, '# ?/?'); put('E6', 46031, '[$-F800]dddd, mmmm dd, yyyy'); put('F6', 1.5, '[h]:mm:ss'); put('G6', false); put('A7', 7, '00000'); put('B7', -1234.567, '#,##0.0_);(#,##0.0)'); put('C7', 1e21); put('D7', 12345.678, '0.00E+00');
  put('A8', 1234.5, '_-* #,##0.00\\ "€"_-;\\-* #,##0.00\\ "€"_-;_-* "-"??\\ "€"_-;_-@_-'); put('B8', 1234.5, '[$€-2] #,##0.00'); put('C8', 46031.75, '[$-409]h:mm AM/PM;@'); put('D8', 46031, 'yyyy-mm-dd;@'); put('E8', 5, '[>10]"muchos";[<=10]"pocos"'); put('F8', 46031, 'mmm-yy'); put('G8', 1500000, '0.0,,"M"');
  sheet['!ref'] = 'A1:G8';
  const out = XLSX.utils.book_new();
  XLSX.utils.book_append_sheet(out, sheet, 'Uno & ñ');
  XLSX.utils.book_append_sheet(out, XLSX.utils.aoa_to_sheet([]), 'Vacía');
  XLSX.utils.book_append_sheet(out, XLSX.utils.aoa_to_sheet([['a', null, 'c'], [], [1]]), 'Tres');
  return out;
};
for (const [name, bookType] of [['planilla.xlsx', 'xlsx'], ['vieja.xls', 'xls'], ['más vieja.xls', 'biff5'], ['xml.xls', 'xlml']]) await add(name, XLSX.write(book(), { type: 'buffer', bookType, compression: true }));
// Rust muestra los valores sin formato: tienen su propia prueba.
const small = XLSX.utils.book_new();
XLSX.utils.book_append_sheet(small, { A1: { t: 's', v: 'ñ' }, B2: { t: 'n', v: 1234.5, z: '#,##0.00' }, C2: { t: 'b', v: true }, '!ref': 'A1:C2' }, 'Hoja');
for (const bookType of ['xlsb', 'ods']) await add(`valores.${bookType}`, XLSX.write(small, { type: 'buffer', bookType, compression: true }), 'application/vnd.ms-excel');
await add('sin nombre', XLSX.write(book(), { type: 'buffer', bookType: 'xlsx', compression: true }), 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet');
for (const text of ['a,b\n1,2', 'fecha,monto\n2026-01-05,"1,234.50"\n5/1/2026,$12.5\n', 'a;b\n1,5;2\n', '\ufeffñ,é\n1,2\n', 'x|y\n1|2', 'a,b\n\n\n,c\n', '', 'solo texto', '=1+1,TRUE,false,50%,1e5,12:30,"a ""b"" c","l1\nl2"', 'sep=;\na;b', '  x , y ', '="001",="a"', '0123,1.50,12345678901234567890', 'x,"abre\nx,y', 'a,b\r\nc,d\r\n', 'a\rb', 'a,,,\n,,,\n', 'a,b,c\n1\n', '"a;b";c,d;e'])
  await add('tabla.csv', text);
await add('tabla.tsv', 'a\tb\n001\t2.50\n');
await add('tabla', 'a,b\n1,2\n', 'text/csv');

// ── PDF ──
const pdf = (objects) => {
  let out = '%PDF-1.7\n';
  const at = objects.map((o, i) => { const from = out.length; out += `${i + 1} 0 obj\n${o}\nendobj\n`; return from; });
  const xref = out.length;
  out += `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n${at.map((n) => `${String(n).padStart(10, '0')} 00000 n \n`).join('')}trailer\n<</Size ${objects.length + 1}/Root 1 0 R>>\nstartxref\n${xref}\n%%EOF`;
  return Buffer.from(out, 'latin1');
};
const stream = (text, packed) => { const data = packed ? deflateSync(Buffer.from(text, 'latin1')).toString('latin1') : text; return `<</Length ${data.length}${packed ? '/Filter/FlateDecode' : ''}>>stream\n${data}\nendstream`; };
const FONTS = '<</Font<</F 3 0 R/B 4 0 R/U 5 0 R>>>>';
const cmap = '/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /x def /CMapType 2 def 1 begincodespacerange <0000> <ffff> endcodespacerange 4 beginbfchar <0004> <0020> <0001> <00f1> <0002> <D83DDE00> <0003> <00660069> endbfchar 1 beginbfrange <0010> <0012> <0041> endbfrange endcmap end end';
const pages = (packed, ...contents) => pdf([
  '<</Type/Catalog/Pages 2 0 R>>',
  `<</Type/Pages/Kids[${contents.map((_, i) => `${8 + 2 * i} 0 R`).join(' ')}]/Count ${contents.length}/MediaBox[0 0 600 800]/Resources ${FONTS}>>`,
  '<</Type/Font/Subtype/Type1/BaseFont/Helvetica/Encoding/WinAnsiEncoding>>',
  '<</Type/Font/Subtype/Type1/BaseFont/Times-Bold/Encoding<</BaseEncoding/WinAnsiEncoding/Differences[1/ntilde/fi/Euro]>>>>',
  '<</Type/Font/Subtype/Type0/BaseFont/X/Encoding/Identity-H/DescendantFonts[6 0 R]/ToUnicode 7 0 R>>',
  '<</Type/Font/Subtype/CIDFontType2/BaseFont/X/CIDSystemInfo<</Registry(Adobe)/Ordering(Identity)/Supplement 0>>/DW 600>>',
  stream(cmap, packed),
  ...contents.flatMap((c, i) => [`<</Type/Page/Parent 2 0 R/Contents ${9 + 2 * i} 0 R>>`, stream(c, packed)]),
]);
await add('una.pdf', pages(false, 'BT /F 12 Tf 50 700 Td (Hola mundo) Tj 0 -14 Td (segunda l\\355nea) Tj ET'));
await add('varias.pdf', pages(true, 'BT /F 12 Tf 14 TL 50 700 Td (Uno) Tj T* (dos) Tj (tres) \' ET', 'BT /B 20 Tf 50 700 Td (T\\355tulo \\200) Tj /F 10 Tf 0 -30 Td (p\\341gina dos) Tj ET', ''));
await add('kerning.pdf', pages(true, 'BT /F 12 Tf 50 700 Td [(Pala) 20 (bra) -300 (otra) -1200 (lejos)] TJ ET BT /F 12 Tf 300 700 Td (misma altura) Tj ET'));
await add('unicode.pdf', pages(true, 'BT /U 12 Tf 50 700 Td <0001000200030004> Tj 0 -20 Td <0010001100120004> Tj /B 12 Tf 0 -20 Td (a\\001o \\002n \\003) Tj ET'));
await add('adjunto', pages(true, 'BT /F 12 Tf 50 700 Td (por su tipo) Tj ET'), 'application/pdf');

// ── Texto y lo demás ──
await add('notas.md', '# Hola\n\nñandú 😀\n');
await add('datos', '{"a":1}', 'application/json');
await add('nota.txt', 'con\0cero');
await add('raro.xyz', 'texto igual');
await add('binario.bin', Buffer.from([1, 0, 2]));
await add('largo.txt', 'a'.repeat(200_001));

for (const c of cases) if (c.text.length > 100_000) { c.file = undefined; c.long = c.text.length; c.text = c.text.slice(200_000); }
console.log(JSON.stringify(cases, null, 1));
