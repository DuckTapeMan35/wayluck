use super::{
    protocol::wayluck_wm_outline_v1::{self, WayluckWmOutlineV1},
    scene_of,
    transaction::add,
};
use crate::{
    Wayluck,
    entities::{
        OutlineId,
        outlines::{Line, OutlineChange},
    },
    render::argb,
    windows::Change,
};
use smithay::{
    reexports::wayland_server::{Client, DataInit, Dispatch, DisplayHandle, backend::ClientId},
    utils::Rectangle,
};

impl Dispatch<WayluckWmOutlineV1, OutlineId> for Wayluck {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _outline: &WayluckWmOutlineV1,
        request: wayluck_wm_outline_v1::Request,
        id: &OutlineId,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        use wayluck_wm_outline_v1::Request;
        let (transaction, change) = match request {
            Request::Destroy => return,
            Request::Place {
                transaction,
                scene,
                x,
                y,
                width,
                height,
            } => {
                let rect = Rectangle::new((x, y).into(), (width, height).into());
                (transaction, OutlineChange::Place(scene_of(&scene), rect))
            }
            Request::Hide { transaction } => (transaction, OutlineChange::Hide),
            Request::Instant { transaction } => (transaction, OutlineChange::Instant),
            Request::StartFrom {
                transaction,
                x,
                y,
                width,
                height,
            } => {
                let from = Rectangle::new((x, y).into(), (width, height).into());
                (transaction, OutlineChange::StartFrom(from))
            }
            Request::LeaveTo {
                transaction,
                x,
                y,
                width,
                height,
            } => {
                let to = Rectangle::new((x, y).into(), (width, height).into());
                (transaction, OutlineChange::LeaveTo(to))
            }
            Request::Line {
                transaction,
                width,
                color,
                radius,
            } => {
                let line = Line {
                    width,
                    color: argb(color).components(),
                    radius,
                };
                (transaction, OutlineChange::Line(line))
            }
            Request::Clip {
                transaction,
                x,
                y,
                width,
                height,
            } => {
                let clip = Rectangle::new((x, y).into(), (width, height).into());
                (transaction, OutlineChange::Clip(clip))
            }
        };
        add(&transaction, Change::Outline(*id, change));
    }

    fn destroyed(
        state: &mut Self,
        _client: ClientId,
        _outline: &WayluckWmOutlineV1,
        id: &OutlineId,
    ) {
        id.despawn(state);
    }
}
