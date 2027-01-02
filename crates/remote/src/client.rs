//! The side of the pages.

use crate::flow::{Inlet, Taken, arriving};
use crate::lock;
use crate::messages::{self, FileQuestion, PortNews, SocketNews, StreamNews as StreamTold};
use crate::messages::{Answer, ArchiveQuestion, Ask, Controlled, Id, MAX_BODY, PIECE, Question, Tell};
use spook_engine::{Areas, Browser, Services};
use spook_ipc::{Channel, Handle, Receiver, Sender, VERSION};
use spook_net::policies::{Policies, Space};
use spook_net::{
    Bit, Changed, Contents, Control, Controller, Cookie, Done, Ended, Error, Event, EventStream, Inside,
    Lender, Limits, Loading, Loads, Message, News, Place, Prefix, Received, Request, Response, Rest,
    ScriptCookie, ScriptCookies, Socket, SocketOrder, StreamMessage, StreamNews, Tell as TellLoad,
    TellSocket, TellStream, Ticket, Url, ports, relay,
};
use spook_storage::Archive;
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, channel};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Instant;

type Watcher = Box<dyn Fn() -> bool + Send>;
type Shared<T> = Arc<Mutex<T>>;

/// How much of packets is read before the browser hears of it. It lets much more wait.
const READ: usize = 64 << 10;

const GONE: &str = "the browser is gone";

/// Everything that a process of pages can ask for, from the browser at the other
/// end. `on_gone` is called once that ends, after which nothing works any more.
pub fn connect(
    channel: Channel,
    on_gone: impl FnOnce(spook_ipc::Error) + Send + 'static,
) -> Result<Services, spook_ipc::Error> {
    let Channel { sender, mut receiver } = channel;
    let (Tell::Hello { version, keeps_data, has_archives }, _) = receiver.receive()? else {
        return Err(spook_ipc::Error::Broken("the first message is not a greeting"));
    };
    if version != VERSION {
        return Err(spook_ipc::Error::Broken("the browser is of another version"));
    }
    let link = Arc::new(Link {
        sender: Mutex::new(sender),
        next: AtomicU64::new(1),
        questions: Mutex::new(Some(HashMap::new())),
        open: Mutex::default(),
        watchers: Mutex::default(),
        keeps_data,
    });
    // What happens is told on another thread, as whoever hears of it may have a
    // question. That waits for the first thread.
    let (events, inbox) = channel_of_events();
    // The browser hears that everything here is gone once nobody uses it, so
    // the threads do not count.
    let own = Arc::downgrade(&link);
    std::thread::Builder::new().name("services".into()).spawn(move || {
        for (tell, body) in inbox {
            if let Some(own) = own.upgrade() {
                own.hear(tell, body);
            }
        }
        if let Some(own) = own.upgrade() {
            own.end();
        }
    })?;
    let own = Arc::downgrade(&link);
    std::thread::Builder::new().name("browser".into()).spawn(move || {
        let error = read(&own, &mut receiver, &events);
        // Nobody waits for answers that will not come.
        if let Some(own) = own.upgrade() {
            lock(&own.questions).take();
        }
        drop(events);
        on_gone(error);
    })?;
    let archive = |which| Arc::new(Remote { link: link.clone(), which }) as Arc<dyn Archive>;
    Ok(Services {
        network: Arc::new(Network(link.clone())),
        cookies: link.clone(),
        areas: link.clone(),
        archives: has_archives.then(|| [0, 1, 2, 3].map(archive)),
        browser: link,
    })
}

type Events = mpsc::Sender<(Tell, Vec<u8>)>;

fn channel_of_events() -> (Events, mpsc::Receiver<(Tell, Vec<u8>)>) {
    channel()
}

type Waiting = mpsc::Sender<(Answer, Vec<u8>, Vec<Handle>)>;

struct Link {
    sender: Mutex<Sender>,
    next: AtomicU64,
    /// Who waits for answers, or nothing if there will be none.
    questions: Mutex<Option<HashMap<Id, Waiting>>>,
    open: Mutex<Open>,
    watchers: Mutex<Vec<Watcher>>,
    keeps_data: bool,
}

/// What goes on.
#[derive(Default)]
struct Open {
    is_over: bool,
    loads: HashMap<Id, Arc<LoadSide>>,
    files: HashMap<Id, Inlet>,
    sockets: HashMap<Id, Arc<TellSocket>>,
    streams: HashMap<Id, Shared<(Ended, TellStream)>>,
    ports: HashMap<Id, OpenPorts>,
    /// Service workers that were asked, by the number of that. Nothing if it is
    /// not known yet how to stop that.
    working: HashMap<Id, Option<Loading>>,
}

/// Who hears of ports, and how much they have read.
#[derive(Clone)]
struct OpenPorts(Arc<ports::Tell>, Arc<dyn Fn(usize) + Send + Sync>);

struct LoadSide {
    body: Option<Contents>,
    arrived: OnceLock<Arc<AtomicUsize>>,
    tell: Mutex<TellLoad>,
    controller: Option<Arc<dyn Controller>>,
    policies: Option<Arc<Policies>>,
    around: Option<Arc<Policies>>,
}

/// Says something about a number when it is dropped.
struct OnDrop {
    link: Weak<Link>,
    ask: Option<Ask>,
}

impl Drop for OnDrop {
    fn drop(&mut self) {
        if let (Some(link), Some(ask)) = (self.link.upgrade(), self.ask.take()) {
            link.say(&ask);
        }
    }
}

impl Link {
    fn id(&self) -> Id {
        self.next.fetch_add(1, Ordering::Relaxed)
    }

    fn on_drop(self: &Arc<Self>, ask: Ask) -> OnDrop {
        OnDrop { link: Arc::downgrade(self), ask: Some(ask) }
    }

    /// Whoever waits for something hears of it if the browser is gone, so
    /// nobody has to know here.
    fn say(&self, ask: &Ask) {
        let _ = lock(&self.sender).send(ask, &[]);
    }

    /// The body goes first. Nothing else comes between the two.
    fn say_with(&self, body: &[u8], ask: &Ask) {
        let mut sender = lock(&self.sender);
        for piece in body.chunks(PIECE) {
            if sender.send(&Ask::Part(piece.to_vec()), &[]).is_err() {
                return;
            }
        }
        let _ = sender.send(ask, &[]);
    }

    /// The same for what may be partly in files of the user. Those stay where they are.
    fn say_with_contents(&self, body: &Contents, ask: &Ask) -> Result<(), Error> {
        let bits = || body.bits();
        if bits().any(|bit| matches!(bit, Bit::Disk)) {
            return Err(Error::Network("a file is out of reach".to_owned()));
        }
        let mut sender = lock(&self.sender);
        for bit in bits() {
            let sent = match bit {
                Bit::Memory(bytes) => {
                    bytes.chunks(PIECE).try_for_each(|piece| sender.send(&Ask::Part(piece.to_vec()), &[]))
                }
                Bit::Borrowed { number, start, size } => {
                    sender.send(&Ask::PartOfFile { number, start, size }, &[])
                }
                Bit::Disk => Ok(()),
            };
            if sent.is_err() {
                return Ok(());
            }
        }
        let _ = sender.send(ask, &[]);
        Ok(())
    }

    /// Waits for an answer. There is none if the browser is gone.
    fn ask(&self, question: Question) -> Option<(Answer, Vec<u8>, Vec<Handle>)> {
        let (id, (sender, answer)) = (self.id(), channel());
        lock(&self.questions).as_mut()?.insert(id, sender);
        self.say(&Ask::Question(id, question));
        answer.recv().ok()
    }

    fn load_side(&self, id: Id) -> Option<Arc<LoadSide>> {
        lock(&self.open).loads.get(&id).cloned()
    }

    fn hear(self: &Arc<Self>, tell: Tell, body: Vec<u8>) {
        match tell {
            Tell::Hello { .. } | Tell::Part(_) | Tell::Answer(..) | Tell::CookiesChanged => {}
            Tell::Start { id, mut response, is_file } => {
                let Some(load) = self.load_side(id) else {
                    if is_file {
                        self.say(&Ask::StopFile(id));
                    }
                    return;
                };
                if is_file {
                    let own = Arc::downgrade(self);
                    let (inlet, file) = arriving(move |taken| {
                        if let Some(own) = own.upgrade() {
                            own.say(&match taken {
                                Taken::Bytes(bytes) => Ask::TookFile(id, bytes),
                                Taken::Stop => Ask::StopFile(id),
                            });
                        }
                    });
                    lock(&self.open).files.insert(id, inlet);
                    response.rest = Some(Rest::new(file));
                }
                if let Some(count) = &response.times.arrived {
                    let _ = load.arrived.set(count.clone());
                }
                (lock(&load.tell))(Event::Start(response));
            }
            Tell::Data(id, data) => {
                if let Some(load) = self.load_side(id) {
                    (lock(&load.tell))(Event::Data(data.into()));
                }
            }
            Tell::End(id, result, count) => {
                let load = lock(&self.open).loads.remove(&id);
                if let Some(load) = load {
                    if let (Some(arrived), Some(count)) = (load.arrived.get(), count) {
                        arrived.store(count, Ordering::Relaxed);
                    }
                    (lock(&load.tell))(Event::End(result));
                }
            }
            Tell::Noted { id, is_around, found } => {
                let load = self.load_side(id);
                let policies = load
                    .as_ref()
                    .and_then(|load| if is_around { load.around.as_ref() } else { load.policies.as_ref() });
                if let Some(policies) = policies {
                    policies.note(found);
                }
            }
            Tell::File(id, piece) => {
                if let Some(file) = lock(&self.open).files.get(&id) {
                    // If nobody reads it, the browser hears of that.
                    let _ = file.push(piece);
                }
            }
            Tell::FileAgain(id, size) => {
                if let Some(file) = lock(&self.open).files.get(&id) {
                    file.again(size);
                }
            }
            Tell::Uploaded(id, bytes) => {
                if let Some(load) = self.load_side(id) {
                    (lock(&load.tell))(Event::Sent(bytes));
                }
            }
            Tell::EndFile(id, result) => {
                let file = lock(&self.open).files.remove(&id);
                if let (Some(file), Err(error)) = (file, result) {
                    file.fail(error);
                }
            }
            Tell::AskController(id, turn, mut request, has_body) => {
                let load = self.load_side(id).filter(|_| has_body);
                request.body = load.and_then(|load| load.body.clone());
                self.ask_controller(id, turn, *request);
            }
            Tell::LeaveController(turn) => {
                let working = lock(&self.open).working.remove(&turn);
                drop(working);
            }
            Tell::Socket(id, news) => self.hear_of_socket(id, news, body),
            Tell::Stream(id, news) => self.hear_of_stream(id, news, body),
            Tell::Ports(id, news) => {
                let Some(OpenPorts(tell, read)) = lock(&self.open).ports.get(&id).cloned() else { return };
                tell(match news {
                    PortNews::Own(own) => ports::News::Own(own),
                    PortNews::Problem { url, code, text } => ports::News::Problem { url, code, text },
                    PortNews::Gathered => ports::News::Gathered,
                    PortNews::Found { number, address } => ports::News::Found { number, address },
                    PortNews::Packet { from, to, bytes } => {
                        ports::News::Packet(ports::Arrived::new([from, to], bytes, read))
                    }
                });
            }
            Tell::StreamEnded(id, load) => {
                let stream = lock(&self.open).streams.get(&id).cloned();
                if let Some(stream) = stream {
                    (lock(&stream).0)(*load);
                }
            }
        }
    }

    fn ask_controller(self: &Arc<Self>, id: Id, turn: Id, request: Request) {
        let Some(controller) = self.load_side(id).and_then(|load| load.controller.clone()) else {
            return self.say(&Ask::Said(turn, spook_net::Said::Nobody));
        };
        lock(&self.open).working.insert(turn, None);
        let own = self.clone();
        let tell = move |said| {
            use spook_net::Said::{Data, End, Fail, Nobody, Pass};
            if matches!(said, Pass | Nobody | Fail(_) | End) {
                // This runs on the thread that would be stopped by dropping it.
                if let Some(Some(working)) = lock(&own.open).working.remove(&turn) {
                    working.detach();
                }
            }
            match said {
                Data(data) if data.len() > PIECE => {
                    let pieces = data.chunks(PIECE).map(|piece| Data(piece.to_vec().into()));
                    pieces.for_each(|piece| own.say(&Ask::Said(turn, piece)));
                }
                said => own.say(&Ask::Said(turn, said)),
            }
        };
        let request = Request { controller: Control::By(controller.clone()), ..request };
        let working = relay(controller, request, tell);
        // It may be done already, or not wanted any more.
        let unwanted = match lock(&self.open).working.get_mut(&turn) {
            Some(place) => place.replace(working),
            None => Some(working),
        };
        drop(unwanted);
    }

    fn hear_of_socket(self: &Arc<Self>, id: Id, news: SocketNews, body: Vec<u8>) {
        let socket = {
            let mut open = lock(&self.open);
            match news {
                SocketNews::Closed(_) => open.sockets.remove(&id),
                _ => open.sockets.get(&id).cloned(),
            }
        };
        let Some(tell) = socket else { return };
        tell(match news {
            SocketNews::Cookies => {
                let own = Arc::downgrade(self);
                News::Cookies(Received::new(move || {
                    if let Some(own) = own.upgrade() {
                        own.say(&Ask::KeepCookies(id));
                    }
                }))
            }
            SocketNews::Open { protocol, extensions } => News::Open { protocol, extensions },
            SocketNews::Message { is_text: true } => News::Message(Message::Text(text(body))),
            SocketNews::Message { is_text: false } => News::Message(Message::Binary(body)),
            SocketNews::Sent(bytes) => News::Sent(bytes),
            SocketNews::Closing => News::Closing,
            SocketNews::Closed(end) => News::Closed(end),
        });
    }

    fn hear_of_stream(self: &Arc<Self>, id: Id, news: StreamTold, body: Vec<u8>) {
        let Some(stream) = lock(&self.open).streams.get(&id).cloned() else { return };
        (lock(&stream).1)(match news {
            StreamTold::Open => StreamNews::Open,
            StreamTold::Message { kind, id: last, origin } => {
                let room = self.on_drop(Ask::TookFromStream(id));
                StreamNews::Message(StreamMessage::new([kind, text(body), last, origin], room))
            }
            StreamTold::Interrupted => StreamNews::Interrupted,
            StreamTold::Failed => StreamNews::Failed,
        });
    }

    /// The browser is gone, and with it everything that goes on.
    fn end(&self) {
        let open = std::mem::replace(&mut *lock(&self.open), Open { is_over: true, ..Open::default() });
        for load in open.loads.into_values() {
            (lock(&load.tell))(Event::End(Err(Error::Network(GONE.to_owned()))));
        }
        for file in open.files.into_values() {
            file.fail(GONE.to_owned());
        }
        for tell in open.sockets.into_values() {
            let reason = String::new();
            tell(News::Closed(spook_net::End { code: 1006, reason, is_clean: false, has_failed: true }));
        }
        for stream in open.streams.into_values() {
            (lock(&stream).1)(StreamNews::Failed);
        }
    }
}

fn read(link: &Weak<Link>, receiver: &mut Receiver, events: &Events) -> spook_ipc::Error {
    let mut body = Vec::new();
    loop {
        let (tell, handles) = match receiver.receive() {
            Ok(message) => message,
            Err(error) => return error,
        };
        match tell {
            Tell::Part(part) => body.extend(part),
            Tell::Answer(id, answer) => {
                let body = std::mem::take(&mut body);
                let link = link.upgrade();
                let waiting = link.and_then(|link| lock(&link.questions).as_mut()?.remove(&id));
                if let Some(waiting) = waiting {
                    // Whoever asked waits, so this arrives.
                    let _ = waiting.send((answer, body, handles));
                }
            }
            // Before the answers after it, so that who changed a cookie finds that
            // there is news. Watchers have no questions, as with cookies here.
            Tell::CookiesChanged => {
                if let Some(link) = link.upgrade() {
                    let mut watchers = std::mem::take(&mut *lock(&link.watchers));
                    watchers.retain(|watcher| watcher());
                    lock(&link.watchers).extend(watchers);
                }
            }
            // The other thread ends after this one.
            tell => _ = events.send((tell, std::mem::take(&mut body))),
        }
    }
}

fn text(bytes: Vec<u8>) -> String {
    // The browser only sends what was text, so this copies nothing.
    String::from_utf8(bytes).unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
}

struct Network(Arc<Link>);

impl Network {
    fn load_observed(&self, request: Request, mut prefix: Option<Prefix>, done: Done) -> Loading {
        let (mut done, mut answer) = (Some(done), None::<Response>);
        let tell = move |event| match event {
            Event::Sent(_) => {}
            Event::Start(response) => answer = Some(*response),
            Event::Data(data) => {
                if let Some(answer) = &mut answer {
                    answer.body.extend_from_slice(&data);
                    if prefix.as_ref().is_some_and(|(ready, _)| ready(&answer.body))
                        && let Some((_, inspect)) = prefix.take()
                    {
                        inspect(answer);
                    }
                }
            }
            Event::End(result) => {
                let none = || Error::Network("there is no answer".to_owned());
                let result = result.and_then(|()| answer.take().ok_or_else(none));
                if let Some(done) = done.take() {
                    done(result);
                }
            }
        };
        self.start(request, Box::new(tell))
    }
}

impl Loads for Network {
    fn load(&self, request: Request, done: Done) -> Loading {
        self.load_observed(request, None, done)
    }

    fn load_with_prefix(&self, request: Request, prefix: Prefix, done: Done) -> Loading {
        self.load_observed(request, Some(prefix), done)
    }

    fn start(&self, mut request: Request, mut tell: TellLoad) -> Loading {
        let link = &self.0;
        let body = request.body.take();
        // Files do not count, as they do not go anywhere.
        let in_memory = |body: &Contents| -> usize {
            body.bits().map(|bit| if let Bit::Memory(bytes) = bit { bytes.len() } else { 0 }).sum()
        };
        if body.as_ref().is_some_and(|body| in_memory(body) > MAX_BODY) {
            tell(Event::End(Err(Error::TooLarge)));
            return Loading::new(|| ());
        }
        let (controlled, controller) = match std::mem::take(&mut request.controller) {
            Control::Unknown => (Controlled::Unknown, None),
            Control::Nobody => (Controlled::Nobody, None),
            Control::By(controller) => (Controlled::Here, Some(controller)),
        };
        let id = link.id();
        let (policies, around) = (request.policies.clone(), request.around.clone());
        let is_kept = request.keepalive;
        let side = Arc::new(LoadSide {
            arrived: OnceLock::new(),
            tell: Mutex::new(tell),
            // A service worker may want to see it.
            body: body.clone().filter(|_| controller.is_some()),
            controller,
            policies,
            around,
        });
        {
            let mut open = lock(&link.open);
            if open.is_over {
                drop(open);
                (lock(&side.tell))(Event::End(Err(Error::Network(GONE.to_owned()))));
                return Loading::new(|| ());
            }
            open.loads.insert(id, side);
        }
        let has_body = body.is_some();
        let ask = Ask::Load { id, request: Box::new(request), has_body, controller: controlled };
        if let Err(error) = link.say_with_contents(&body.unwrap_or_default(), &ask) {
            let side = lock(&link.open).loads.remove(&id);
            if let Some(side) = side {
                (lock(&side.tell))(Event::End(Err(error)));
            }
            return Loading::new(|| ());
        }
        if is_kept {
            link.say(&Ask::KeepLoad(id));
        }
        let own = link.clone();
        Loading::new(move || {
            // Those that are over are not there any more.
            let load = lock(&own.open).loads.remove(&id);
            if load.is_some() {
                own.say(&Ask::StopLoad(id));
            }
        })
    }

    fn preconnect(&self, url: &Url, place: Option<&Place>, with_credentials: bool, reach: Space) {
        let (url, place) = (url.clone(), place.cloned());
        self.0.say(&Ask::Preconnect { url, place, with_credentials, reach });
    }

    fn prepare_name(&self, url: &Url, place: Option<&Place>) {
        self.0.say(&Ask::PrepareName { url: url.clone(), place: place.cloned() });
    }

    fn open_socket(
        &self,
        mut request: Request,
        origin: String,
        protocols: Vec<String>,
        limits: Limits,
        tell: TellSocket,
    ) -> Socket {
        let (link, id) = (&self.0, self.0.id());
        request.controller = Control::Nobody;
        // Policies are asked before connecting, and what they do not allow is
        // told about these by the number of the socket.
        let (policies, around) = (request.policies.clone(), request.around.clone());
        let noted = LoadSide {
            body: None,
            arrived: OnceLock::new(),
            tell: Mutex::new(Box::new(|_| ())),
            controller: None,
            policies,
            around,
        };
        {
            let mut open = lock(&link.open);
            open.sockets.insert(id, Arc::new(tell));
            open.loads.insert(id, Arc::new(noted));
        }
        link.say(&Ask::OpenSocket { id, request: Box::new(request), origin, protocols, limits });
        let end = OnSocketDrop(link.clone(), id);
        Socket::new(move |order| {
            let OnSocketDrop(link, id) = &end;
            match order {
                SocketOrder::Send(Message::Text(text)) => {
                    link.say_with(text.as_bytes(), &Ask::SendToSocket { id: *id, is_text: true });
                }
                SocketOrder::Send(Message::Binary(bytes)) => {
                    link.say_with(&bytes, &Ask::SendToSocket { id: *id, is_text: false });
                }
                SocketOrder::Close(reason) => link.say(&Ask::CloseSocket(*id, reason)),
                SocketOrder::Taken(bytes) => link.say(&Ask::TookFromSocket(*id, bytes)),
            }
        })
    }

    fn leave_body(&self, body: Contents, to: &Url) -> Option<u64> {
        let (id, (sender, answer)) = (self.0.id(), channel());
        lock(&self.0.questions).as_mut()?.insert(id, sender);
        let ask = Ask::Question(id, Question::LeaveBody(to.clone()));
        if self.0.say_with_contents(&body, &ask).is_err() {
            if let Some(questions) = lock(&self.0.questions).as_mut() {
                questions.remove(&id);
            }
            return None;
        }
        match answer.recv() {
            Ok((Answer::Number(number), ..)) => Some(number),
            _ => None,
        }
    }

    fn borrow(&self, ticket: Ticket) -> Contents {
        Contents::borrowed(ticket, Arc::new(Files(self.0.clone())))
    }

    fn open_ports(&self, settings: ports::Settings, tell: ports::Tell) -> ports::Ports {
        let (link, id) = (&self.0, self.0.id());
        let (own, count) = (Arc::downgrade(link), AtomicUsize::new(0));
        let read = move |length| {
            // Not each packet is worth a message.
            if count.fetch_add(length, Ordering::Relaxed) + length >= READ {
                let length = count.swap(0, Ordering::Relaxed);
                if let Some(own) = own.upgrade() {
                    own.say(&Ask::TookPackets(id, length));
                }
            }
        };
        {
            let mut open = lock(&link.open);
            if !open.is_over {
                open.ports.insert(id, OpenPorts(Arc::new(tell), Arc::new(read)));
            }
        }
        link.say(&Ask::OpenPorts(id, Box::new(settings)));
        let end = OnPortsDrop(link.clone(), id);
        ports::Ports::new(move |order| {
            let OnPortsDrop(link, id) = &end;
            link.say(&match order {
                ports::Order::Find { number, host, port } => Ask::FindAddress { id: *id, number, host, port },
                ports::Order::Send { from, to, bytes } => Ask::SendPacket { id: *id, from, to, bytes },
            });
        })
    }

    fn listen(&self, mut request: Request, ended: Ended, tell: TellStream) -> EventStream {
        let (link, id) = (&self.0, self.0.id());
        request.controller = Control::Nobody;
        let (policies, around) = (request.policies.clone(), request.around.clone());
        let noted = LoadSide {
            body: None,
            arrived: OnceLock::new(),
            tell: Mutex::new(Box::new(|_| ())),
            controller: None,
            policies,
            around,
        };
        {
            let mut open = lock(&link.open);
            open.streams.insert(id, Arc::new(Mutex::new((ended, tell))));
            open.loads.insert(id, Arc::new(noted));
        }
        link.say(&Ask::Listen { id, request: Box::new(request) });
        let own = link.clone();
        EventStream::new(Loading::new(move || {
            let mut open = lock(&own.open);
            let dropped = (open.streams.remove(&id), open.loads.remove(&id));
            drop(open);
            drop(dropped);
            own.say(&Ask::DropStream(id));
        }))
    }

    fn storage_to_clear(&self, _: &dyn Fn(&str) -> bool) -> Vec<String> {
        match self.0.ask(Question::StorageToClear) {
            Some((Answer::Names(names), ..)) => names,
            _ => Vec::new(),
        }
    }
}

/// Files of the user, which the browser reads.
struct Files(Arc<Link>);

impl Files {
    fn ask(&self, number: u64, question: FileQuestion) -> io::Result<(Answer, Vec<u8>)> {
        match self.0.ask(Question::File(number, question)) {
            Some((Answer::Failed(error), ..)) => Err(error),
            Some((answer, bytes, _)) => Ok((answer, bytes)),
            None => Err(io::Error::other(GONE)),
        }
    }
}

impl Lender for Files {
    fn read(&self, number: u64, start: u64, size: u64) -> io::Result<Vec<u8>> {
        let mut all = Vec::new();
        while (all.len() as u64) < size {
            let done = all.len() as u64;
            let size = (size - done).min(PIECE as u64);
            let (_, bytes) = self.ask(number, FileQuestion::Read { start: start + done, size })?;
            if bytes.len() as u64 != size {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            if all.is_empty() { all = bytes } else { all.extend(bytes) }
        }
        Ok(all)
    }

    fn look(&self, number: u64, names: &[String]) -> Option<Inside> {
        match self.ask(number, FileQuestion::Look(names.to_vec())).ok()?.0 {
            Answer::Inside(Some(messages::Inside::File(ticket, modified))) => {
                let lender = Arc::new(Self(self.0.clone()));
                Some(Inside::File(Contents::borrowed(ticket, lender), modified))
            }
            Answer::Inside(Some(messages::Inside::Directory)) => Some(Inside::Directory),
            _ => None,
        }
    }

    fn list(&self, number: u64, names: &[String]) -> io::Result<Vec<(String, bool)>> {
        match self.ask(number, FileQuestion::List(names.to_vec()))?.0 {
            Answer::Listed(all) => Ok(all),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    fn end(&self, number: u64) {
        self.0.say(&Ask::EndFile(number));
    }
}

struct OnPortsDrop(Arc<Link>, Id);

impl Drop for OnPortsDrop {
    fn drop(&mut self) {
        let dropped = lock(&self.0.open).ports.remove(&self.1);
        drop(dropped);
        self.0.say(&Ask::ClosePorts(self.1));
    }
}

struct OnSocketDrop(Arc<Link>, Id);

impl Drop for OnSocketDrop {
    fn drop(&mut self) {
        let mut open = lock(&self.0.open);
        let dropped = (open.sockets.remove(&self.1), open.loads.remove(&self.1));
        drop(open);
        drop(dropped);
        self.0.say(&Ask::DropSocket(self.1));
    }
}

impl ScriptCookies for Link {
    fn text(&self, url: &Url, place: &Place) -> String {
        match self.ask(Question::CookieText(url.clone(), place.clone())) {
            Some((Answer::Text(text), ..)) => text,
            _ => String::new(),
        }
    }

    fn list(&self, url: &Url, place: &Place) -> Vec<ScriptCookie> {
        match self.ask(Question::Cookies(url.clone(), place.clone())) {
            Some((Answer::Cookies(cookies), ..)) => cookies,
            _ => Vec::new(),
        }
    }

    fn set(&self, url: &Url, place: &Place, text: &str) -> bool {
        let question = Question::SetCookie(url.clone(), place.clone(), text.to_owned());
        matches!(self.ask(question), Some((Answer::Flag(true), ..)))
    }

    fn changes(&self, whose: &[(Url, Place)], seen: &mut u64) -> Vec<Changed> {
        match self.ask(Question::CookieChanges(whose.to_vec(), *seen)) {
            Some((Answer::Changes(changes, until), ..)) => {
                *seen = until;
                changes
            }
            _ => Vec::new(),
        }
    }

    fn watch(&self, watcher: Watcher) {
        let mut watchers = lock(&self.watchers);
        watchers.push(watcher);
        drop(watchers);
        // Once is enough, but doing it again does no harm.
        self.say(&Ask::WatchCookies);
    }
}

impl Areas for Link {
    fn read(&self, key: &str) -> String {
        match self.ask(Question::Area(key.to_owned())) {
            Some((Answer::LongText, body, _)) => text(body),
            _ => String::new(),
        }
    }

    fn write(&self, key: &str, text: String) {
        self.say_with(text.as_bytes(), &Ask::WriteArea(key.to_owned()));
    }

    fn forget(&self, key: &str) {
        self.say(&Ask::ForgetArea(key.to_owned()));
    }

    fn sizes(&self) -> HashMap<String, u64> {
        match self.ask(Question::AreaSizes) {
            Some((Answer::AreaSizes(sizes), ..)) => sizes,
            _ => HashMap::new(),
        }
    }
}

/// The browser does these itself. Pages have no way to ask for them.
impl Browser for Link {
    fn cookies(&self, _: &Url) -> Vec<Cookie> {
        Vec::new()
    }

    fn remove_cookies(&self, _: &str) {}

    fn count_cookies(&self) -> BTreeMap<String, usize> {
        BTreeMap::new()
    }

    fn forget_site(&self, _: &str) {}

    fn sign_in(&self, _: &Url, _: &str, _: &str) {}

    fn note_challenge(&self, url: &Url) -> bool {
        matches!(self.ask(Question::NoteChallenge(url.clone())), Some((Answer::Flag(true), ..)))
    }

    fn keeps_data(&self) -> bool {
        self.keeps_data
    }

    fn save(&self, _: bool) -> Option<Instant> {
        None
    }

    fn finish(&self) {
        // What it answers is of no use, only when.
        let _ = self.ask(Question::Finish);
    }
}

/// An archive of the browser.
struct Remote {
    link: Arc<Link>,
    which: u8,
}

impl Remote {
    fn ask(&self, question: ArchiveQuestion) -> io::Result<(Answer, Vec<Handle>)> {
        match self.link.ask(Question::Archive(self.which, question)) {
            Some((Answer::Failed(error), ..)) => Err(error),
            Some((answer, _, handles)) => Ok((answer, handles)),
            None => Err(io::Error::other(GONE)),
        }
    }

    fn file(&self, question: ArchiveQuestion) -> io::Result<File> {
        let (_, handles) = self.ask(question)?;
        handles.into_iter().next().map(File::from).ok_or_else(|| io::Error::other("there is no file"))
    }
}

fn owned(part: Option<&str>) -> Option<String> {
    part.map(str::to_owned)
}

impl Archive for Remote {
    fn open(&self, key: &str, part: Option<&str>) -> io::Result<File> {
        self.file(ArchiveQuestion::Open(key.to_owned(), owned(part)))
    }

    fn remove(&self, key: &str, part: Option<&str>) -> io::Result<()> {
        self.ask(ArchiveQuestion::Remove(key.to_owned(), owned(part))).map(|_| ())
    }

    fn put_aside(&self, key: &str, part: Option<&str>) -> io::Result<()> {
        self.ask(ArchiveQuestion::PutAside(key.to_owned(), owned(part))).map(|_| ())
    }

    fn draft(&self, key: &str) -> io::Result<File> {
        self.file(ArchiveQuestion::Draft(key.to_owned()))
    }

    fn replace(&self, key: &str) -> io::Result<()> {
        self.ask(ArchiveQuestion::Replace(key.to_owned())).map(|_| ())
    }

    fn size(&self, key: &str) -> Option<u64> {
        match self.ask(ArchiveQuestion::Size(key.to_owned())) {
            Ok((Answer::Size(size), _)) => size,
            _ => None,
        }
    }

    fn sizes(&self) -> BTreeMap<String, u64> {
        match self.ask(ArchiveQuestion::Sizes) {
            Ok((Answer::Sizes(sizes), _)) => sizes,
            _ => BTreeMap::new(),
        }
    }

    fn parts(&self, key: &str) -> io::Result<Vec<(String, u64)>> {
        match self.ask(ArchiveQuestion::Parts(key.to_owned()))? {
            (Answer::Parts(parts), _) => Ok(parts),
            _ => Err(io::Error::other("the answer is about something else")),
        }
    }
}
