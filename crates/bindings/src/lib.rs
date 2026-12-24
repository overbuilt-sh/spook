//! Web APIs: what scripts see of a document and of the browser around it.
//!
//! Modules follow the specifications. Each interface is a table of members
//! that [`webidl`] installs. How objects and nodes keep each other alive is
//! described in docs/decisions/0005-script-objects.md.

mod animations;
mod caches;
mod cpu;
mod crypto;
mod cssom;
mod dom;
mod editing;
mod embedder;
mod fetch;
mod files;
mod html;
mod indexed_db;
mod jobs;
mod performance;
mod post;
mod region;
mod service_workers;
mod streams;
mod svg;
mod url_api;
mod url_pattern;
mod wasm;
mod webidl;
mod window;
mod workers;
mod world;
mod wrappers;

pub use cssom::sheets::ScriptSheet;
pub use cssom::view::union;
pub use dom::aria::default_of;
pub use dom::range::{LiveRange, Point, compare_composed as compare_points};
pub use editing::host_of as editing_host;
pub use embedder::FontState;
pub use embedder::{
    Alignment, Behavior, BlobLoader, Connect, Credentials, Embedder, Entry, Kind, Loader, Mode, Navigation,
    Past, Picture, PictureChoice, PictureSource, Pixels, Policies, Rect, Redirect, Request, Response,
    ResponseKind, Scrolling, Side, State, SvgLetter, credentials,
};
pub use embedder::{Clip, Dialog, NewTab, Row, TextPlace, TextStep, TextUnit};
pub use html::assist::{Assist, assist};
pub use html::canvas::SharedSurface;
pub use html::choices::{Choice, ChoiceRequest, pick as pick_choice};
pub use html::clipboard::Tell;
pub use html::dates::formats as date_formats;
pub use html::feed::{Feed, Input};
pub use html::files::{ChosenFile, FileRequest, give as give_files};
pub use html::filled::{Filled, Spot, fill_in, filled};
pub use html::focus::takes_focus;
pub use html::forms::{labeled as labeled_control, value as control_value};
pub use html::gauges;
pub use html::geolocation::{NoPlace, Place, Seeker};
pub use html::hints::{is_for_image, is_picture_type, preload_request};
pub use html::markup::{Markup, encoding_so_far, escape, read as read_markup};
pub use html::notifications::{Notice, Noticed, noticed};
pub use html::permission_status::{Permission, Permit, TellPermit, permits_changed};
pub use html::pickers::{Offer, Picker, PickerKind, PickerRequest, give as give_value};
pub use html::policy::{nonce_of, read_meta};
pub use html::reflect::linked as linked_elements;
pub use html::rendering::blocks as blocks_rendering;
pub use html::reporting::test as report_test;
pub use html::script::ReadyState;
pub use html::session::{Coming, MAX_STEPS, next_serial};
pub use html::storage::{SessionAreas, StorageArea};
pub use html::tabs::{Errand, Tab};
pub use html::validity::{JUDGES, Problem};
pub use html::{access_keys, gamepad, input, pointer_lock, speculation, user_activation};
pub use post::{Post, Rest};
pub use region::Region;
pub use service_workers::{Home, Reserved, ServiceWorkers};
pub use webidl::Cx;
pub use window::{Origin, may_object, may_traverse, objects, open, printing, shown, traversed};
pub use world::World;

use std::sync::LazyLock;
use webidl::Interface;

/// Every interface, parents before what inherits from them.
static INTERFACES: LazyLock<Vec<&Interface>> =
    LazyLock::new(|| [MAIN, svg::elements::ALL, svg::filters::ALL].concat());

const MAIN: &[&Interface] = &[
    &dom::exception::DOM_EXCEPTION,
    &dom::exception::QUOTA_EXCEEDED_ERROR,
    &dom::events::EVENT_TARGET,
    &dom::events::EVENT,
    &dom::events::CUSTOM_EVENT,
    &dom::ui_events::UI_EVENT,
    &dom::ui_events::MOUSE_EVENT,
    &dom::ui_events::POINTER_EVENT,
    &dom::ui_events::WHEEL_EVENT,
    &dom::ui_events::DRAG_EVENT,
    &dom::ui_events::KEYBOARD_EVENT,
    &dom::ui_events::FOCUS_EVENT,
    &dom::ui_events::INPUT_EVENT,
    &dom::ui_events::COMPOSITION_EVENT,
    &dom::ui_events::TEXT_EVENT,
    &dom::ui_events::MESSAGE_EVENT,
    &dom::ui_events::ERROR_EVENT,
    &dom::ui_events::REJECTION_EVENT,
    &dom::ui_events::HASH_CHANGE_EVENT,
    &dom::ui_events::POP_STATE_EVENT,
    &dom::ui_events::PAGE_TRANSITION_EVENT,
    &dom::ui_events::SECURITY_POLICY_VIOLATION_EVENT,
    &html::trusted_types::HTML,
    &html::trusted_types::SCRIPT,
    &html::trusted_types::SCRIPT_URL,
    &html::trusted_types::POLICY,
    &html::trusted_types::FACTORY,
    &html::reporting::REPORTING_OBSERVER,
    &dom::ui_events::BEFORE_UNLOAD_EVENT,
    &dom::ui_events::SUBMIT_EVENT,
    &dom::ui_events::FORM_DATA_EVENT,
    &dom::ui_events::TOGGLE_EVENT,
    &dom::ui_events::COMMAND_EVENT,
    &dom::ui_events::STORAGE_EVENT,
    &html::cookies::CHANGE_EVENT,
    &dom::ui_events::PROGRESS_EVENT,
    &dom::ui_events::ANIMATION_EVENT,
    &dom::ui_events::TRANSITION_EVENT,
    &dom::ui_events::MEDIA_QUERY_EVENT,
    &dom::ui_events::CLOSE_EVENT,
    &dom::ui_events::CLIPBOARD_EVENT,
    &dom::ui_events::TRACK_EVENT,
    &dom::ui_events::DEVICE_MOTION_EVENT,
    &dom::ui_events::DEVICE_ORIENTATION_EVENT,
    &indexed_db::VERSION_CHANGE_EVENT,
    &indexed_db::DOM_STRING_LIST,
    &indexed_db::FACTORY,
    &indexed_db::DATABASE,
    &indexed_db::TRANSACTION,
    &indexed_db::REQUEST,
    &indexed_db::OPEN_REQUEST,
    &indexed_db::OBJECT_STORE,
    &indexed_db::INDEX,
    &indexed_db::KEY_RANGE,
    &indexed_db::RECORD,
    &indexed_db::CURSOR,
    &indexed_db::CURSOR_WITH_VALUE,
    &dom::node::NODE,
    &dom::attr::ATTR,
    &dom::attr::NAMED_NODE_MAP,
    &dom::character_data::CHARACTER_DATA,
    &dom::character_data::TEXT,
    &dom::character_data::CDATA_SECTION,
    &dom::character_data::COMMENT,
    &dom::character_data::PROCESSING_INSTRUCTION,
    &dom::document::DOCUMENT_TYPE,
    &dom::document::DOCUMENT_FRAGMENT,
    &dom::shadow::SHADOW_ROOT,
    &dom::document::DOCUMENT,
    &dom::document::XML_DOCUMENT,
    &dom::document::DOM_IMPLEMENTATION,
    &dom::element::ELEMENT,
    &dom::token_list::DOM_TOKEN_LIST,
    &dom::collection::NODE_LIST,
    &dom::collection::RADIO_NODE_LIST,
    &dom::collection::HTML_COLLECTION,
    &dom::collection::ALL,
    &dom::collection::FORM_CONTROLS,
    &dom::collection::OPTIONS,
    &dom::observer::MUTATION_OBSERVER,
    &dom::observer::MUTATION_RECORD,
    &dom::range::ABSTRACT_RANGE,
    &dom::range::STATIC_RANGE,
    &dom::range::RANGE,
    &dom::range::SELECTION,
    &dom::traversal::NODE_FILTER,
    &dom::traversal::TREE_WALKER,
    &dom::traversal::NODE_ITERATOR,
    &dom::abort::ABORT_CONTROLLER,
    &dom::abort::ABORT_SIGNAL,
    &html::scheduler::SCHEDULER,
    &html::scheduler::TASK_CONTROLLER,
    &html::scheduler::TASK_SIGNAL,
    &html::scheduler::PRIORITY_CHANGE_EVENT,
    &html::parsing::DOM_PARSER,
    &html::parsing::XML_SERIALIZER,
    &html::elements::HTML_ELEMENT,
    &html::elements::UNKNOWN,
    &html::elements::ANCHOR,
    &html::elements::AREA,
    &html::media::AUDIO_VIDEO,
    &html::media::AUDIO,
    &html::media::VIDEO,
    &html::media::TIME_RANGES,
    &html::media::source::SOURCE,
    &html::media::source::BUFFERS,
    &html::media::source::BUFFER,
    &html::media::ERROR,
    &html::media::QUALITY,
    &html::media::tracks::TRACKS,
    &html::media::tracks::TRACK,
    &html::media::tracks::CUES,
    &html::elements::BASE,
    &html::elements::BODY,
    &html::elements::BR,
    &html::elements::BUTTON,
    &html::elements::CANVAS,
    &html::elements::DATA,
    &html::elements::DATA_LIST,
    &html::elements::DETAILS,
    &html::overlays::dialog::DIALOG,
    &html::overlays::close_watcher::CLOSE_WATCHER,
    &html::user_activation::USER_ACTIVATION,
    &html::gamepad::GAMEPAD,
    &html::gamepad::BUTTON,
    &html::gamepad::EVENT,
    &html::idle::IDLE_DEADLINE,
    &html::clipboard::CLIPBOARD,
    &html::geolocation::GEOLOCATION,
    &html::geolocation::POSITION,
    &html::geolocation::COORDINATES,
    &html::geolocation::POSITION_ERROR,
    &html::notifications::NOTIFICATION,
    &html::permission_status::PERMISSIONS,
    &html::permission_status::PERMISSION_STATUS,
    &html::permissions::PERMISSIONS_POLICY,
    &html::elements::DIRECTORY,
    &html::elements::DIV,
    &html::elements::DLIST,
    &html::elements::EMBED,
    &html::elements::FIELD_SET,
    &html::elements::FONT,
    &html::elements::FORM,
    &html::elements::FRAME,
    &html::elements::FRAME_SET,
    &html::elements::HEAD,
    &html::elements::HEADING,
    &html::elements::HR,
    &html::elements::HTML,
    &html::elements::IFRAME,
    &html::elements::IMAGE,
    &html::elements::INPUT,
    &html::elements::LABEL,
    &html::elements::LEGEND,
    &html::elements::LI,
    &html::elements::LINK,
    &html::elements::MAP,
    &html::elements::MARQUEE,
    &html::elements::MENU,
    &html::elements::META,
    &html::elements::METER,
    &html::elements::MOD,
    &html::elements::OBJECT,
    &html::elements::OLIST,
    &html::elements::OPT_GROUP,
    &html::elements::OPTION,
    &html::elements::OUTPUT,
    &html::elements::PARAGRAPH,
    &html::elements::PARAM,
    &html::elements::PICTURE,
    &html::elements::PRE,
    &html::elements::PROGRESS,
    &html::elements::QUOTE,
    &html::elements::SCRIPT,
    &html::elements::SELECT,
    &html::elements::SLOT,
    &html::elements::SOURCE,
    &html::elements::SPAN,
    &html::elements::STYLE,
    &html::elements::TABLE_CAPTION,
    &html::elements::TABLE_CELL,
    &html::elements::TABLE_COL,
    &html::elements::TABLE,
    &html::elements::TABLE_ROW,
    &html::elements::TABLE_SECTION,
    &html::elements::TEMPLATE,
    &html::elements::TEXT_AREA,
    &html::elements::TIME,
    &html::elements::TITLE,
    &html::elements::TRACK,
    &html::elements::ULIST,
    &html::elements::MATHML_ELEMENT,
    &html::elements::MATHML_ANCHOR,
    &html::canvas::CONTEXT,
    &html::canvas::OFFSCREEN_CANVAS,
    &html::canvas::OFFSCREEN_CONTEXT,
    &html::canvas::BITMAP_CONTEXT,
    #[cfg(feature = "webgl")]
    &html::canvas::webgl::CONTEXT,
    #[cfg(feature = "webgl")]
    &html::canvas::webgl::SHADER,
    #[cfg(feature = "webgl")]
    &html::canvas::webgl::PROGRAM,
    #[cfg(feature = "webgl")]
    &html::canvas::webgl::LOCATION,
    #[cfg(feature = "webgl")]
    &html::canvas::webgl::BUFFER,
    #[cfg(feature = "webgl")]
    &html::canvas::webgl::TEXTURE,
    #[cfg(feature = "webgl")]
    &html::canvas::webgl::FRAMEBUFFER,
    #[cfg(feature = "webgl")]
    &html::canvas::webgl::RENDERBUFFER,
    &html::canvas::IMAGE_BITMAP,
    &html::canvas::CANVAS_GRADIENT,
    &html::canvas::CANVAS_PATTERN,
    &html::canvas::TEXT_METRICS,
    &html::canvas::IMAGE_DATA,
    &html::canvas::PATH_2D,
    &html::dataset::DOM_STRING_MAP,
    &html::validity::VALIDITY,
    &html::form_data::FORM_DATA,
    &html::custom_elements::REGISTRY,
    &html::internals::INTERNALS,
    &html::internals::STATES,
    &html::location::LOCATION,
    &html::history::HISTORY,
    &html::navigation::NAVIGATION,
    &html::navigation::ENTRY,
    &html::navigation::DESTINATION,
    &html::navigation::TRANSITION,
    &html::navigation::ACTIVATION,
    &html::navigation::NAVIGATE_EVENT,
    &html::navigation::CHANGE_EVENT,
    &html::navigation::CONTROLLER,
    &html::navigator::NAVIGATOR,
    &html::plugins::PLUGIN_ARRAY,
    &html::plugins::MIME_TYPE_ARRAY,
    &html::navigator::SCREEN,
    &cssom::visual_viewport::VISUAL_VIEWPORT,
    &caches::CACHE,
    &caches::CACHE_STORAGE,
    &crypto::CRYPTO,
    &crypto::CRYPTO_KEY,
    &crypto::SUBTLE_CRYPTO,
    &html::storage::STORAGE,
    &html::cookies::COOKIE_STORE,
    &html::storage_manager::STORAGE_MANAGER,
    &html::locks::LOCK,
    &html::locks::LOCK_MANAGER,
    &html::messaging::MESSAGE_CHANNEL,
    &html::messaging::MESSAGE_PORT,
    &html::broadcast::BROADCAST_CHANNEL,
    &html::event_source::EVENT_SOURCE,
    &html::websocket::WEB_SOCKET,
    &html::websocket_stream::WEB_SOCKET_STREAM,
    &html::websocket_stream::WEB_SOCKET_ERROR,
    &html::websocket::CLOSE_EVENT,
    &workers::WORKER,
    &workers::SHARED_WORKER,
    &workers::WORKER_SCOPE,
    &workers::DEDICATED_SCOPE,
    &workers::SHARED_SCOPE,
    &workers::WORKER_LOCATION,
    &workers::WORKER_NAVIGATOR,
    &cssom::declaration::STYLE_DECLARATION,
    &animations::TIMELINE,
    &animations::transition::VIEW_TRANSITION,
    &animations::transition::TYPE_SET,
    &animations::DOCUMENT_TIMELINE,
    &animations::effect::EFFECT,
    &animations::effect::KEYFRAME_EFFECT,
    &animations::player::ANIMATION,
    &animations::player::CSS_ANIMATION,
    &animations::player::CSS_TRANSITION,
    &dom::ui_events::PLAYBACK_EVENT,
    &cssom::fonts::FONT_FACE,
    &cssom::fonts::FONT_FACE_SET,
    &dom::ui_events::FONTS_EVENT,
    &cssom::sheets::STYLE_SHEET,
    &cssom::sheets::SHEET,
    &cssom::sheets::SHEET_LIST,
    &cssom::sheets::RULE_LIST,
    &cssom::sheets::MEDIA_LIST,
    &cssom::sheets::RULE,
    &cssom::sheets::STYLE_RULE,
    &cssom::sheets::GROUPING_RULE,
    &cssom::sheets::SCOPE_RULE,
    &cssom::sheets::STARTING_STYLE_RULE,
    &cssom::sheets::CONDITION_RULE,
    &cssom::sheets::MEDIA_RULE,
    &cssom::sheets::SUPPORTS_RULE,
    &cssom::sheets::CONTAINER_RULE,
    &cssom::sheets::LAYER_BLOCK_RULE,
    &cssom::sheets::LAYER_STATEMENT_RULE,
    &cssom::sheets::IMPORT_RULE,
    &cssom::sheets::FONT_FACE_RULE,
    &cssom::sheets::NESTED_DECLARATIONS,
    &cssom::sheets::PAGE_RULE,
    &cssom::sheets::MARGIN_RULE,
    &cssom::sheets::COUNTER_STYLE_RULE,
    &cssom::sheets::FONT_PALETTE_RULE,
    &cssom::sheets::KEYFRAME_RULE,
    &cssom::sheets::KEYFRAMES_RULE,
    &cssom::media::MEDIA_QUERY_LIST,
    &cssom::caret::CARET_POSITION,
    &cssom::geometry::POINT_READ_ONLY,
    &cssom::geometry::POINT,
    &cssom::geometry::RECT_READ_ONLY,
    &cssom::geometry::RECT,
    &cssom::geometry::QUAD,
    &cssom::geometry::MATRIX_READ_ONLY,
    &cssom::geometry::MATRIX,
    &cssom::view::RECT_LIST,
    &html::files::FILE_LIST,
    &html::data_transfer::DATA_TRANSFER,
    &html::data_transfer::DATA_TRANSFER_ITEM_LIST,
    &html::data_transfer::DATA_TRANSFER_ITEM,
    &cssom::observers::RESIZE_OBSERVER,
    &cssom::observers::RESIZE_ENTRY,
    &cssom::observers::RESIZE_SIZE,
    &cssom::observers::INTERSECTION_OBSERVER,
    &cssom::observers::INTERSECTION_ENTRY,
    &fetch::headers::HEADERS,
    &fetch::request::REQUEST,
    &fetch::response::RESPONSE,
    &fetch::blob::BLOB,
    &fetch::blob::FILE,
    &fetch::file_reader::FILE_READER,
    &fetch::file_reader::FILE_READER_SYNC,
    &fetch::xhr::XHR_TARGET,
    &fetch::xhr::XHR_UPLOAD,
    &fetch::xhr::XHR,
    &url_api::URL,
    &url_api::SEARCH_PARAMS,
    &url_pattern::URL_PATTERN,
    &html::encoding::TEXT_ENCODER,
    &html::encoding::TEXT_DECODER,
    &streams::readable::READABLE_STREAM,
    &streams::controller::DEFAULT_CONTROLLER,
    &streams::bytes::BYTE_CONTROLLER,
    &streams::byob::BYOB_REQUEST,
    &streams::reader::DEFAULT_READER,
    &streams::reader::BYOB_READER,
    &streams::writable::WRITABLE_STREAM,
    &service_workers::CONTAINER,
    &service_workers::REGISTRATION,
    &service_workers::SERVICE_WORKER,
    &service_workers::SCOPE,
    &service_workers::CLIENTS,
    &service_workers::CLIENT,
    &service_workers::WINDOW_CLIENT,
    &service_workers::EXTENDABLE_EVENT,
    &service_workers::NOTIFICATION_EVENT,
    &service_workers::PRELOAD_MANAGER,
    &service_workers::FETCH_EVENT,
    &service_workers::COOKIE_MANAGER,
    &service_workers::COOKIE_EVENT,
    &service_workers::INSTALL_EVENT,
    &service_workers::EXTENDABLE_MESSAGE_EVENT,
    &files::HANDLE,
    &files::FILE_HANDLE,
    &files::DIRECTORY_HANDLE,
    &files::WRITABLE_FILE_STREAM,
    &files::ACCESS_HANDLE,
    &streams::writable::WRITABLE_CONTROLLER,
    &streams::writer::WRITER,
    &streams::transform::TRANSFORM_STREAM,
    &streams::transform::TRANSFORM_CONTROLLER,
    &streams::strategy::BYTE_LENGTH,
    &streams::strategy::COUNT,
    &streams::text::TEXT_ENCODER_STREAM,
    &streams::text::TEXT_DECODER_STREAM,
    &streams::compression::COMPRESSION_STREAM,
    &streams::compression::DECOMPRESSION_STREAM,
    &performance::PERFORMANCE,
    &performance::PERFORMANCE_NAVIGATION,
    &performance::entries::ENTRY,
    &performance::entries::MARK,
    &performance::entries::MEASURE,
    &performance::entries::RESOURCE,
    &performance::entries::NAVIGATION,
    &performance::entries::PAINT,
    &performance::entries::SERVER_TIMING,
    &performance::entries::TIMING,
    &performance::observer::OBSERVER,
    &performance::observer::LIST,
    &wasm::MODULE,
    &wasm::INSTANCE,
    &wasm::MEMORY,
    &wasm::TABLE,
    &wasm::GLOBAL,
    &wasm::TAG,
    &wasm::EXCEPTION,
    &wasm::SUSPENDING,
    &window::WINDOW,
];

#[cfg(test)]
mod tests {
    #[test]
    fn interfaces_come_after_their_parents() {
        let names: Vec<&str> = super::INTERFACES.iter().map(|interface| interface.name).collect();
        for (at, interface) in super::INTERFACES.iter().enumerate() {
            let is_known = interface.parent.is_none_or(|parent| names[..at].contains(&parent));
            assert!(is_known, "{} comes too early", interface.name);
        }
    }
}
