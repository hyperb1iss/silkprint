use pretty_assertions::assert_eq;

use super::super::archive::tests::zip_of;
use super::*;

const W: &str = "xmlns:w='w' xmlns:r='r' xmlns:m='m' xmlns:mc='mc' xmlns:a='a' xmlns:wp='wp' xmlns:v='v' xmlns:o='o'";

struct Package(Vec<(&'static str, String)>);

impl Package {
    fn new(body: &str) -> Self {
        Self(vec![(
            "word/document.xml",
            format!("<w:document {W}><w:body>{body}</w:body></w:document>"),
        )])
    }

    fn with(mut self, path: &'static str, root: &str, content: &str) -> Self {
        self.0
            .push((path, format!("<w:{root} {W}>{content}</w:{root}>")));
        self
    }

    fn relations(mut self, content: &str) -> Self {
        let source = format!("<Relationships>{content}</Relationships>");
        self.0.push(("word/_rels/document.xml.rels", source));
        self
    }

    fn convert(&self) -> Converted {
        let files: Vec<(&str, &[u8])> = self
            .0
            .iter()
            .map(|(path, content)| (*path, content.as_bytes()))
            .collect();
        convert(&zip_of(&files)).expect("convert")
    }

    fn body(&self) -> String {
        self.convert().body
    }
}

fn p(settings: &str, text: &str) -> String {
    format!("<w:p><w:pPr>{settings}</w:pPr><w:r><w:t>{text}</w:t></w:r></w:p>")
}

fn r(settings: &str, text: &str) -> String {
    format!("<w:r><w:rPr>{settings}</w:rPr><w:t xml:space='preserve'>{text}</w:t></w:r>")
}

fn item(list: u8, level: u8, text: &str) -> String {
    let settings = format!("<w:numPr><w:ilvl w:val='{level}'/><w:numId w:val='{list}'/></w:numPr>");
    p(&settings, text)
}

const STYLES: &str = "
    <w:style w:type='paragraph' w:default='1' w:styleId='Normal'><w:name w:val='Normal'/></w:style>
    <w:style w:type='paragraph' w:styleId='T'><w:name w:val='Title'/></w:style>
    <w:style w:type='paragraph' w:styleId='H1'><w:name w:val='heading 1'/><w:rPr><w:b/></w:rPr></w:style>
    <w:style w:type='paragraph' w:styleId='Mine'><w:name w:val='My Heading'/><w:basedOn w:val='H1'/></w:style>
    <w:style w:type='paragraph' w:styleId='Q'><w:name w:val='Quote'/><w:rPr><w:i/></w:rPr></w:style>
    <w:style w:type='paragraph' w:styleId='TOC1'><w:name w:val='toc 1'/></w:style>
    <w:style w:type='paragraph' w:styleId='LoopA'><w:name w:val='a'/><w:basedOn w:val='LoopB'/></w:style>
    <w:style w:type='paragraph' w:styleId='LoopB'><w:name w:val='b'/><w:basedOn w:val='LoopA'/></w:style>
    <w:style w:type='character' w:styleId='S'><w:name w:val='Strong'/><w:rPr><w:b/></w:rPr></w:style>";

const NUMBERS: &str = "
    <w:abstractNum w:abstractNumId='0'>
      <w:lvl w:ilvl='0'><w:start w:val='1'/><w:numFmt w:val='decimal'/><w:lvlText w:val='%1.'/><w:pPr><w:ind w:left='720'/></w:pPr></w:lvl>
      <w:lvl w:ilvl='1'><w:start w:val='1'/><w:numFmt w:val='lowerLetter'/><w:lvlText w:val='%1.%2)'/><w:pPr><w:ind w:left='1440'/></w:pPr></w:lvl>
    </w:abstractNum>
    <w:abstractNum w:abstractNumId='1'>
      <w:lvl w:ilvl='0'><w:numFmt w:val='bullet'/><w:lvlText w:val='·'/></w:lvl>
      <w:lvl w:ilvl='1'><w:numFmt w:val='bullet'/><w:lvlText w:val='☐'/></w:lvl>
    </w:abstractNum>
    <w:num w:numId='1'><w:abstractNumId w:val='0'/></w:num>
    <w:num w:numId='2'><w:abstractNumId w:val='1'/></w:num>
    <w:num w:numId='3'><w:abstractNumId w:val='0'/><w:lvlOverride w:ilvl='0'><w:startOverride w:val='1'/></w:lvlOverride></w:num>";

#[test]
fn styles_and_runs_become_formatting() {
    let body = [
        p("<w:pStyle w:val='T'/>", "Report"),
        p("<w:pStyle w:val='TOC1'/>", "Intro 3"),
        p("<w:pStyle w:val='Mine'/>", "Intro"),
        format!(
            "<w:p>{}{}{}{}{}{}</w:p>",
            r("", "plain "),
            r("<w:rStyle w:val='S'/>", "bold"),
            r("<w:b w:val='0'/><w:i/>", " slanted"),
            r("<w:vertAlign w:val='superscript'/>", "2"),
            r("<w:vanish/>", "secret"),
            r("<w:rFonts w:ascii='Consolas'/>", " code"),
        ),
        p("<w:pStyle w:val='Q'/>", "said"),
        p("<w:pStyle w:val='LoopA'/>", "still here"),
    ]
    .concat();

    let converted = Package::new(&body)
        .with("word/styles.xml", "styles", STYLES)
        .convert();

    assert_eq!(
        converted.body,
        "# Report\n\n## Intro\n\nplain **bold** _slanted_^2^ `code`\n\n> _said_\n\nstill here\n"
    );
    assert_eq!(converted.metadata.title.as_deref(), Some("Report"));
}

#[test]
fn styles_that_build_on_the_title_are_text() {
    let styles = "
        <w:style w:type='paragraph' w:styleId='Title'><w:name w:val='Title'/><w:basedOn w:val='Normal'/></w:style>
        <w:style w:type='paragraph' w:styleId='Subtitle'><w:name w:val='Subtitle'/><w:basedOn w:val='Title'/></w:style>
        <w:style w:type='paragraph' w:styleId='Author'><w:name w:val='Author'/><w:basedOn w:val='Title'/></w:style>
        <w:style w:type='paragraph' w:styleId='Part'><w:name w:val='Part'/><w:basedOn w:val='heading1'/></w:style>
        <w:style w:type='paragraph' w:styleId='heading1'><w:name w:val='heading 1'/></w:style>";
    let body = [
        p("<w:pStyle w:val='Title'/>", "Report"),
        p("<w:pStyle w:val='Subtitle'/>", "In short"),
        p("<w:pStyle w:val='Author'/>", "A. One"),
        p("<w:pStyle w:val='Part'/>", "Start"),
    ]
    .concat();

    let converted = Package::new(&body)
        .with("word/styles.xml", "styles", styles)
        .convert();

    assert_eq!(
        converted.body,
        "# Report\n\nIn short\n\nA. One\n\n## Start\n"
    );
    assert_eq!(converted.metadata.title.as_deref(), Some("Report"));
}

#[test]
fn only_entries_of_the_contents_are_left_out() {
    let styles = format!(
        "{STYLES}<w:style w:type='paragraph' w:styleId='TH'><w:name w:val='TOC Heading'/></w:style>"
    );
    let convert = |body: &[String]| {
        Package::new(&body.concat())
            .with("word/styles.xml", "styles", &styles)
            .body()
    };
    let title = |text: &str| p("<w:pStyle w:val='TH'/>", text);
    let entry = |text: &str| p("<w:pStyle w:val='TOC1'/>", text);

    assert_eq!(
        convert(&[
            title("Inhalt"),
            entry("Preface iv"),
            entry("Intro 3"),
            p("", "text")
        ]),
        "text\n"
    );
    assert_eq!(
        convert(&[title("Notice"), entry("Not an entry."), p("", "text")]),
        "# Notice\n\nNot an entry.\n\ntext\n"
    );
}

#[test]
fn boxes_in_front_of_a_line_make_it_a_task() {
    let body = [
        p("", "☒ done"),
        format!(
            "<w:p><w:r><w:sym w:font='Wingdings' w:char='F0A8'/></w:r>{}</w:p>",
            r("", " to do")
        ),
        p("", "☐ yes ☒ no"),
        p("", "☒"),
    ]
    .concat();

    assert_eq!(
        Package::new(&body).body(),
        "- [x] done\n- [ ] to do\n\n☐ yes ☑ no\n\n☑\n"
    );
}

#[test]
fn lists_nest_count_and_continue() {
    let body = [
        item(1, 0, "one"),
        item(1, 1, "inner"),
        item(1, 1, "second"),
        p("<w:ind w:left='720'/>", "more on one"),
        item(1, 0, "two"),
        p("", "a break"),
        item(1, 0, "three"),
        item(3, 0, "again"),
        item(2, 0, "dot"),
        item(2, 1, "tick"),
        item(9, 0, "unknown list"),
        item(0, 0, "no list"),
    ]
    .concat();

    let markdown = Package::new(&body)
        .with("word/numbering.xml", "numbering", NUMBERS)
        .body();

    assert_eq!(
        markdown,
        "1. one\n\n   1. inner\n   2. second\n\n   more on one\n\n2. two\n\na break\n\n3. three\n\n1) again\n\n- dot\n  - [ ] tick\n\nunknown list\n\nno list\n"
    );
}

#[test]
fn lists_start_over_only_where_they_say() {
    // The way Pandoc writes a list: every level starts over at a number, and
    // a list without marks holds the paragraphs that go on with an item.
    let numbers = "
        <w:abstractNum w:abstractNumId='0'>
          <w:lvl w:ilvl='0'><w:start w:val='1'/><w:numFmt w:val='decimal'/><w:lvlText w:val='%1.'/><w:pPr><w:ind w:left='720'/></w:pPr></w:lvl>
          <w:lvl w:ilvl='1'><w:start w:val='1'/><w:numFmt w:val='decimal'/><w:lvlText w:val='%2.'/><w:pPr><w:ind w:left='1440'/></w:pPr></w:lvl>
        </w:abstractNum>
        <w:abstractNum w:abstractNumId='1'>
          <w:lvl w:ilvl='0'><w:numFmt w:val='bullet'/><w:lvlText w:val=' '/><w:pPr><w:ind w:left='720'/></w:pPr></w:lvl>
        </w:abstractNum>
        <w:num w:numId='1'><w:abstractNumId w:val='0'/></w:num>
        <w:num w:numId='2'><w:abstractNumId w:val='0'/>
          <w:lvlOverride w:ilvl='0'><w:startOverride w:val='1'/></w:lvlOverride>
          <w:lvlOverride w:ilvl='1'><w:startOverride w:val='4'/></w:lvlOverride></w:num>
        <w:num w:numId='3'><w:abstractNumId w:val='1'/></w:num>";
    let body = [
        item(1, 0, "one"),
        item(3, 0, "more on one"),
        item(1, 0, "two"),
        item(2, 1, "four"),
        item(2, 1, "five"),
        item(1, 0, "three"),
        p("", "a break"),
        item(2, 0, "again"),
    ]
    .concat();

    let markdown = Package::new(&body)
        .with("word/numbering.xml", "numbering", numbers)
        .body();

    assert_eq!(
        markdown,
        "1. one\n\n   more on one\n\n2. two\n\n   4. four\n   5. five\n\n3. three\n\na break\n\n1. again\n"
    );
}

#[test]
fn numbered_headings_keep_their_numbers() {
    let heading = |level: u8, text: &str| {
        p(
            &format!(
                "<w:pStyle w:val='H1'/><w:numPr><w:ilvl w:val='{level}'/><w:numId w:val='1'/></w:numPr>"
            ),
            text,
        )
    };
    let body = [
        heading(0, "Scope"),
        heading(0, "Terms"),
        heading(1, "Parties"),
    ]
    .concat();

    let markdown = Package::new(&body)
        .with("word/styles.xml", "styles", STYLES)
        .with("word/numbering.xml", "numbering", NUMBERS)
        .body();

    assert_eq!(markdown, "# 1\\. Scope\n\n# 2\\. Terms\n\n# 2.a) Parties\n");
}

#[test]
fn revisions_show_the_current_text() {
    let body = format!(
        "<w:p>{}<w:del>{}</w:del><w:ins>{}</w:ins></w:p>",
        r("", "keep "),
        r("", "old"),
        r("", "new"),
    );

    assert_eq!(Package::new(&body).body(), "keep new\n");
}

#[test]
fn links_fields_and_bookmarks_lead_somewhere() {
    let body = format!(
        "<w:p><w:hyperlink r:id='web'>{link}</w:hyperlink> <w:hyperlink r:id='bad'>{evil}</w:hyperlink>
         <w:r><w:fldChar w:fldCharType='begin'/></w:r><w:r><w:instrText> REF spot \\h </w:instrText></w:r>
         <w:r><w:fldChar w:fldCharType='separate'/></w:r>{see}<w:r><w:fldChar w:fldCharType='end'/></w:r>{after}</w:p>
         <w:p><w:pPr><w:outlineLvl w:val='1'/></w:pPr><w:bookmarkStart w:id='0' w:name='spot'/>{place}</w:p>",
        link = r("<w:u w:val='single'/>", "site"),
        evil = r("", "evil"),
        see = r("", " see"),
        after = r("", " end"),
        place = r("", "The Place"),
    );

    let markdown = Package::new(&body)
        .relations(
            "<Relationship Id='web' Type='x/hyperlink' Target='https://e.com/a' TargetMode='External'/>
             <Relationship Id='bad' Type='x/hyperlink' Target='javascript:alert(1)' TargetMode='External'/>",
        )
        .body();

    assert_eq!(
        markdown,
        "[site](https://e.com/a)evil [see](#the-place) end\n\n## The Place\n"
    );
}

#[test]
fn an_open_field_hides_only_its_own_paragraph() {
    let body = format!(
        "<w:p><w:r><w:fldChar w:fldCharType='begin'/></w:r>{}</w:p>{}",
        r("", "hidden"),
        p("", "shown")
    );

    assert_eq!(Package::new(&body).body(), "shown\n");
}

#[test]
fn notes_are_numbered_in_reading_order() {
    let body = "<w:p><w:r><w:t>a</w:t><w:footnoteReference w:id='7'/></w:r>
        <w:r><w:t>b</w:t><w:endnoteReference w:id='7'/></w:r></w:p>";
    let note = |text: &str| {
        format!(
            "<w:footnote w:id='7'><w:p><w:r><w:footnoteRef/><w:t xml:space='preserve'> {text}</w:t></w:r></w:p></w:footnote>"
        )
    };

    let markdown = Package::new(body)
        .with("word/footnotes.xml", "footnotes", &note("foot"))
        .with("word/endnotes.xml", "endnotes", &note("end"))
        .body();

    assert_eq!(markdown, "a[^1]b[^2]\n\n[^1]: foot\n\n[^2]: end\n");
}

#[test]
fn tables_find_their_headings_and_merges() {
    let cell = |settings: &str, text: &str, bold: bool| {
        let look = if bold { "<w:b/>" } else { "" };
        format!(
            "<w:tc><w:tcPr>{settings}</w:tcPr><w:p>{}</w:p></w:tc>",
            r(look, text)
        )
    };
    let body = format!(
        "<w:tbl><w:tr>{}{}</w:tr><w:tr>{}{}</w:tr><w:tr>{}{}</w:tr><w:tr>{}</w:tr></w:tbl>",
        cell("", "Name", true),
        cell("", "Size", true),
        cell("<w:vMerge w:val='restart'/>", "x", false),
        cell("", "1", false),
        cell("<w:vMerge/>", "hidden", false),
        cell("", "2", false),
        cell("<w:gridSpan w:val='2'/>", "total", false),
    );

    assert_eq!(
        Package::new(&body).body(),
        "| Name | Size |\n| --- | --- |\n| x | 1 |\n|  | 2 |\n| total |  |\n"
    );
}

#[test]
fn a_table_with_one_cell_is_a_box() {
    let body = format!(
        "<w:tbl><w:tr><w:tc>{}{}</w:tc></w:tr></w:tbl>",
        p("", "one"),
        p("", "two")
    );

    assert_eq!(Package::new(&body).body(), "> one\n>\n> two\n");
}

#[test]
fn code_lines_join_into_a_block() {
    let mono = "<w:rFonts w:ascii='Courier New'/>";
    let body = [
        format!("<w:p>{}</w:p>", r(mono, "if x:")),
        format!("<w:p><w:pPr><w:rPr>{mono}</w:rPr></w:pPr></w:p>"),
        format!("<w:p><w:r><w:rPr>{mono}</w:rPr><w:tab/><w:t>y</w:t></w:r></w:p>"),
        p("", "done"),
    ]
    .concat();

    assert_eq!(
        Package::new(&body).body(),
        "```\nif x:\n\n    y\n```\n\ndone\n"
    );
}

#[test]
fn pictures_come_along() {
    let picture = |id: &str, height: u32| {
        format!(
            "<w:r><w:drawing><wp:extent cx='900000' cy='{height}'/><wp:docPr id='1' descr='A  cat'/><a:blip r:embed='{id}'/></w:drawing></w:r>"
        )
    };
    let body = format!(
        "<w:p>{}{}{}</w:p><w:p>{}{}</w:p>",
        r("", "before"),
        picture("cat", 900_000),
        r("", "after"),
        r("", "icon "),
        picture("cat", 100_000),
    );
    let mut package = Package::new(&body).relations(
        "<Relationship Id='cat' Type='x/image' Target='media/cat.png'/>
         <Relationship Id='out' Type='x/image' Target='../../../etc/passwd'/>",
    );
    package.0.push(("word/media/cat.png", "bytes".to_string()));

    let converted = package.convert();

    assert_eq!(
        converted.body,
        "before\n\n![A cat](asset:cat.png)\n\nafter\n\nicon ![A cat](asset:cat.png)\n"
    );
    assert_eq!(converted.assets.len(), 1);
}

#[test]
fn text_boxes_and_charts_are_not_lost() {
    let body = format!(
        "<w:p><w:r><mc:AlternateContent><mc:Choice><w:drawing><w:txbxContent>{0}</w:txbxContent></w:drawing></mc:Choice>
         <mc:Fallback><w:pict><w:txbxContent>{0}</w:txbxContent></w:pict></mc:Fallback></mc:AlternateContent></w:r></w:p>
         <w:p><w:r><w:drawing><wp:docPr descr='Sales'/><a:chart r:id='c'/></w:drawing></w:r></w:p>",
        p("", "boxed")
    );

    assert_eq!(
        Package::new(&body).body(),
        "> boxed\n\n_\\[Chart: Sales\\]_\n"
    );
}

#[test]
fn formulas_are_kept() {
    let half = "<m:oMath><m:f><m:num><m:r><m:t>1</m:t></m:r></m:num><m:den><m:r><m:t>2</m:t></m:r></m:den></m:f></m:oMath>";
    let body = format!(
        "<w:p>{}{half}</w:p><w:p><m:oMathPara>{half}</m:oMathPara></w:p>",
        r("", "is ")
    );

    assert_eq!(
        Package::new(&body).body(),
        "is $\\frac{1}{2}$\n\n$$\n\\frac{1}{2}\n$$\n"
    );
}

#[test]
fn headings_are_found_without_styles() {
    let line = |look: &str, text: &str| format!("<w:p>{}</w:p>", r(look, text));
    let long = "Words that go on for longer than any of the headings around them do.";
    let body = [
        line("<w:sz w:val='40'/>", "Memo"),
        line("<w:b/>", "To: someone"),
        line("<w:b/>", "Background"),
        line("", long),
        line("<w:b/>", "The end"),
    ]
    .concat();

    assert_eq!(
        Package::new(&body).body(),
        format!("# Memo\n\n**To: someone**\n\n## Background\n\n{long}\n\n**The end**\n")
    );
}

#[test]
fn symbols_from_picture_fonts_are_translated() {
    let body =
        "<w:p><w:r><w:sym w:font='Wingdings' w:char='F0FC'/><w:sym w:font='Symbol' w:char='F061'/>
        <w:sym w:font='Arial' w:char='zz'/></w:r></w:p>";

    assert_eq!(Package::new(body).body(), "✓α\n");
}

#[test]
fn damaged_documents_report_what_is_wrong() {
    let nested = format!(
        "<w:document xmlns:w='w'><w:body>{}",
        "<w:p>".repeat(100_000)
    );
    let bomb =
        "<!DOCTYPE d [<!ENTITY a 'aaaaaaaaaa'>]><w:document xmlns:w='w'><w:body/></w:document>";
    for bytes in [
        b"PK\x03\x04".to_vec(),
        zip_of(&[("word/other.xml", b"<a/>")]),
        zip_of(&[("word/document.xml", b"<w:document")]),
        zip_of(&[("word/document.xml", b"<document/>")]),
        zip_of(&[("word/document.xml", nested.as_bytes())]),
        zip_of(&[("word/document.xml", bomb.as_bytes())]),
    ] {
        let err = convert(&bytes).expect_err("damaged");
        assert_ne!(err.message, "");
    }
}

#[test]
fn deep_but_legal_nesting_is_survived() {
    let mut inner = p("", "core");
    for _ in 0..40 {
        inner = format!("<w:tbl><w:tr><w:tc>{inner}</w:tc><w:tc/></w:tr></w:tbl>");
    }
    Package::new(&inner).convert();
}
