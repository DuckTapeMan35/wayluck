pub mod layers;
pub mod outlines;
pub mod outputs;
pub mod scenes;
pub mod window_manager;
pub mod windows;
pub mod workspaces;
pub mod x_placed;

use crate::Wayluck;
use std::{collections::HashSet, fmt};

/// Each kind gets an id type, a variant of Entity, the conversions between
/// them, and its arm in despawn, which calls the id's deinit.
macro_rules! kinds {
    ($($kind:ident($id:ident)),* $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Entity {
            $($kind($id)),*
        }

        $(
            #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
            pub struct $id(u32);

            impl $id {
                pub fn new(entities: &mut Entities) -> $id {
                    let id = $id(entities.next());
                    entities.live.insert(Entity::$kind(id));
                    id
                }

                pub fn despawn(self, state: &mut Wayluck) {
                    state.despawn(Entity::$kind(self));
                }
            }

            impl From<$id> for Entity {
                fn from(id: $id) -> Entity {
                    Entity::$kind(id)
                }
            }

            impl TryFrom<Entity> for $id {
                type Error = Entity;

                fn try_from(entity: Entity) -> Result<$id, Entity> {
                    match entity {
                        Entity::$kind(id) => Ok(id),
                        other => Err(other),
                    }
                }
            }

            impl From<$id> for u32 {
                fn from(id: $id) -> u32 {
                    id.0
                }
            }

            impl fmt::Display for $id {
                fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    write!(f, "#{}", self.0)
                }
            }
        )*

        impl Wayluck {
            pub fn despawn(&mut self, entity: Entity) {
                if !self.entities.live.remove(&entity) {
                    return;
                }
                match entity {
                    $(Entity::$kind(id) => id.deinit(self)),*
                }
            }
        }
    };
}

kinds! {
    Window(WindowId),
    Output(OutputId),
    Layer(LayerId),
    XMenu(XMenuId),
    XDock(XDockId),
    Workspace(WorkspaceId),
    Scene(SceneId),
    Outline(OutlineId),
    WindowManager(WindowManagerId),
    Seat(SeatId),
    Effects(EffectsId),
}

// One each, for wayluck's life.
impl SeatId {
    pub fn deinit(self, _state: &mut Wayluck) {}
}

impl EffectsId {
    pub fn deinit(self, _state: &mut Wayluck) {}
}

impl Entity {
    pub fn unwrap<T: TryFrom<Entity, Error = Entity>>(self) -> T {
        T::try_from(self).unwrap_or_else(|e| panic!("{e:?} isn't a {}", std::any::type_name::<T>()))
    }
}

#[derive(Default)]
pub struct Entities {
    last: u32,
    live: HashSet<Entity>,
}

impl Entities {
    fn next(&mut self) -> u32 {
        self.last += 1;
        self.last
    }

    pub fn exists(&self, entity: Entity) -> bool {
        self.live.contains(&entity)
    }
}

impl Wayluck {
    pub fn run_systems(&mut self) {
        self.sync_monitors();
        self.wm_windows_done();
        if let Err(e) = self.display_handle.flush_clients() {
            tracing::warn!("couldn't flush clients: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_entity_is_numbered_once() {
        let mut entities = Entities::default();
        let a = WindowId::new(&mut entities);
        let b = WindowId::new(&mut entities);
        assert_ne!(a, b);
        entities.live.remove(&a.into());
        let c = WindowId::new(&mut entities);
        assert!(![a, b].contains(&c));
    }

    #[test]
    fn an_entity_unwraps_to_its_own_kind() {
        let mut entities = Entities::default();
        let a = WindowId::new(&mut entities);
        let entity: Entity = a.into();
        assert!(entities.exists(entity));
        let back: WindowId = entity.unwrap();
        assert_eq!(back, a);
    }
}
