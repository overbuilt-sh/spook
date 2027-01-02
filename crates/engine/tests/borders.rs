//! Pages that stay on their side of the borders between files, the web and its sites.

use spook_engine::{Borders, Page, Url, Visit, elsewhere, number_elsewhere};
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

    // On the other side, only the history leads back to something else, and the page
    // does not know what that is.
    let url = |text| Url::parse(text).unwrap();
    let mut web = Page::new(100.0, 100.0);
    web.set_borders(Borders::Site("https://example.org".to_owned()));
    let visit = |url| Visit { url, title: String::new(), scroll: 0.0 };
    web.restore(vec![visit(elsewhere(7))], 0);
    for closed in [file, url("data:text/html,a"), elsewhere(7)] {
        web.navigate(closed);
        assert!(web.departure().is_none() && !web.is_loading());
    }
    assert!(web.sibling().departure().is_none());
    web.reload();
    let departure = web.departure().unwrap();
    assert_eq!((number_elsewhere(departure.url()), departure.entry()), (Some(7), Some(0)));
    // It does not come in that way either.
    web.arrive(departure);
    assert!(!web.is_loading() && web.is_stranded());
    web.navigate(url("https://example.com/"));
    assert_eq!(web.departure().unwrap().url().as_str(), "https://example.com/");
    std::fs::remove_file(path).unwrap();
}

/// Another process had the tab for a while, and changed what is in front of this page.
#[test]
fn pages_sleep_and_come_back_as_they_were() {
    let url = |text| Url::parse(text).unwrap();
    let mut page = Page::new(100.0, 100.0);
    page.set_borders(Borders::Nobody);
    page.navigate(url(
        "data:text/html,<title>one</title><script>onclick=()=>document.title='changed'</script>",
    ));
    wait(&mut page, |page| page.title() == "one" && !page.is_loading());
    page.evaluate("document.title = 'changed'").unwrap();
    let (mut visits, _) = page.visits();
    page.sleep();
    assert!(page.is_blank() && !page.is_loading());
    visits.push(Visit { url: elsewhere(3), title: String::new(), scroll: 0.0 });
    page.rouse(visits.clone(), 1, 1);
    page.go(-1);
    wait(&mut page, |page| !page.is_loading());
    assert_eq!((page.title(), page.visits().1, page.visits().0.len()), ("changed", 0, 2));
    // What is at the same place now is another one, even if it has the same address.
    page.sleep();
    page.rouse(visits, 1, 0);
    page.go(-1);
    assert!(page.is_loading());
    wait(&mut page, |page| !page.is_loading());
    assert_eq!(page.title(), "one");
}
