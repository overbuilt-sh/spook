//! Script-created clipboard and drag items.

mod common;
use common::Page;

#[test]
fn removing_an_item_disables_its_wrapper_without_disturbing_duplicates() {
    let mut page = Page::new("", &[]);
    let log = page.run(
        "const dt = new DataTransfer(), items = dt.items;
         const file = new File(['a'], 'note.txt', {type: 'text/plain'});
         const first = items.add(file), second = items.add(file);
         const text = items.add('one', 'text/plain'), types = dt.types;
         console.log(first === items[0], second === items[1], first !== second, text === items[2]);
         items.remove(0);
         console.log(first.kind === '', first.type === '', first.getAsFile(), dt.types !== types);
         console.log(items[0] === second, second.getAsFile() === file, items[1] === text);
         dt.clearData();
         text.getAsString(() => console.log('stale'));
         console.log(text.kind === '', items.length, dt.files.length, second.type);
         items.clear();
         console.log(second.getAsFile(), second.kind === '', dt.files.length);",
    );
    assert_eq!(
        log,
        "true true true true\ntrue true null true\ntrue true true\ntrue 1 1 text/plain\nnull true 0"
    );
}

#[test]
fn replaced_text_keeps_queued_reads_but_stops_new_ones() {
    let mut page = Page::new("", &[]);
    let log = page.run(
        "const dt = new DataTransfer();
         dt.setData('text', 'first');
         const before = dt.types, item = dt.items[0];
         item.getAsString(s => console.log(s));
         dt.setData('Text', 'next');
         item.getAsString(() => console.log('stale'));
         const after = dt.types;
         dt.items.remove(10);
         dt.clearData('text/html');
         console.log(dt.getData('text/plain'), item.type === '', item !== dt.items[0]);
         console.log(before !== after, after === dt.types, Object.isFrozen(after));",
    );
    assert_eq!(log, "next true true\ntrue true true\nfirst");
}

#[test]
fn url_alias_reads_only_the_first_uri_and_preserves_explicit_formats() {
    let mut page = Page::new("", &[]);
    let log = page.run(
        "const dt = new DataTransfer(), all = '# heading\\r\\n\\r\\nhttps://a.test/\\nhttps://b.test/';
         dt.setData('text/uri-list', all);
         console.log(dt.getData(' URL '), dt.getData('text/uri-list') === all);
         console.log(dt.getData('TEXT/URI-LIST;charset=utf-8') === all);
         dt.setData('text/uri-list;charset=utf-8', 'other');
         console.log(dt.getData('text/uri-list;charset=utf-8'), dt.getData('url'));",
    );
    assert_eq!(log, "https://a.test/ true\ntrue\nother https://a.test/");
}

#[test]
fn indexed_items_survive_collection_until_removed_and_release_their_files() {
    let mut page = Page::new("", &[]);
    let log = page.run(
        "const dt = new DataTransfer();
         const item = dt.items.add(new File(['copy'], 'copy.txt'));
         const weak = new WeakRef(item.getAsFile());
         const previous = new WeakRef(dt.items[0]);
         const types = new WeakRef(dt.types);",
    );
    assert_eq!(log, "");
    page.vm.collect_garbage();
    let log = page.run(
        "console.log(previous.deref() === dt.items[0], types.deref() === dt.types, weak.deref()?.name);
         dt.items.clear();",
    );
    assert_eq!(log, "true true copy.txt");
    page.vm.collect_garbage();
    assert_eq!(
        page.run("console.log(item.getAsFile(), weak.deref(), types.deref());"),
        "null undefined undefined"
    );
}

#[test]
fn files_of_scripts_have_entries_side_by_side() {
    let mut page = Page::new("", &[]);
    let log = page.run(
        "const items = new DataTransfer().items;
         items.add('hello', 'text/plain');
         for (const name of ['a.txt', 'b.txt']) items.add(new File([name], name));
         const [text, first, second] = [...items].map(item => item.webkitGetAsEntry());
         console.log(text, first.isFile, first.isDirectory, second.name, second.fullPath,
             first instanceof FileSystemFileEntry && first instanceof FileSystemEntry,
             first.filesystem.root.fullPath, first.filesystem.root.name === '',
             first !== items[1].webkitGetAsEntry());",
    );
    assert_eq!(log, "null true false b.txt /b.txt true / true true");
}
