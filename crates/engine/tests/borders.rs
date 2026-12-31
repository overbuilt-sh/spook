//! Pages that stay on their side of the borders between files and the web.

use spook_engine::{Borders, Page, Url};
use std::time::Duration;

fn wait(page: &mut Page, is_done: impl Fn(&mut Page) -> bool) {
    page.run_until(Duration::from_secs(20), &mut |page| is_done(page));
}

#[test]
fn pages_leave_only_through_their_host() {
    let path = std::env::temp_dir().join(format!("spook-borders-{}.html", std::process::id()));
    std::fs::write(
        &path,
        "<title>file</title><script>onclick = () => location = 'https://example.org/a'</script>",
    )
    .unwrap();
    let file = Url::from_file_path(&path).unwrap();
    let mut page = Page::new(100.0, 100.0);
    page.set_borders(Borders::Files);
    page.navigate(file.clone());
    wait(&mut page, |page| page.title() == "file");
    assert!(page.departure().is_none());
    page.navigate(Url::parse("https://example.org/a").unwrap());
    let departure = page.departure().unwrap();
    assert_eq!((departure.url().as_str(), departure.entry()), ("https://example.org/a", None));
    assert!(!page.is_loading() && page.title() == "file");

    // On the other side, only the history leads to a file.
    let mut web = Page::new(100.0, 100.0);
    web.set_borders(Borders::Web);
    let (visits, current) = page.visits();
    web.restore(visits, current);
    web.navigate(file.clone());
    assert!(web.departure().is_none() && !web.is_loading());
    assert!(web.sibling().departure().is_none());
    web.reload();
    let departure = web.departure().unwrap();
    assert_eq!((departure.url(), departure.entry()), (&file, Some(0)));
    // It does not come in that way either.
    web.arrive(departure);
    assert!(!web.is_loading() && web.is_stranded());
    std::fs::remove_file(path).unwrap();
}
