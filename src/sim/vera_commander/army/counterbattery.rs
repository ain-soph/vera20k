//! Intercept the launcher as well as its incoming payload.
use super::*;

pub(crate) fn threatens(e: &Seen, view: &View, profiles: &Profiles) -> bool {
    if e.invulnerable || !matches!(e.kind, Kind::Naval | Kind::Vehicle) {
        return false;
    }
    let Some(p) = profiles.get(e.type_id) else {
        return false;
    };
    if p.flies || p.ground_range < crate::sim::ai_tower_caps::SIEGE_RANGE {
        return false;
    }
    let reach = p.ground_range.min(64) + 5;
    view.own.iter().any(|u| {
        (u.kind.building() || u.kind == Kind::Harvester)
            && distance_sq(u.cell, e.cell) <= reach * reach
            && profiles
                .get(u.type_id)
                .is_some_and(|asset| p.rate_vs(asset) > 0)
    })
}

pub(super) fn respond(
    sim: &Simulation,
    view: &View,
    profiles: &Profiles,
    state: &mut ArmyState,
    orders: &mut Orders<'_>,
    fleet: &mut Vec<&Own>,
) {
    let mut targets = Vec::new();
    for e in view
        .contacts()
        .filter(|e| !e.invulnerable && matches!(e.kind, Kind::Naval | Kind::Vehicle))
    {
        let Some(p) = profiles.get(e.type_id) else {
            continue;
        };
        let siege = threatens(e, view, profiles);
        if !siege
            && !(p.hits_ships
                && view.own.iter().any(|a| {
                    a.kind == Kind::Naval
                        && profiles
                            .get(a.type_id)
                            .is_some_and(|aa| aa.hits_air() && p.rate_vs(aa) > 0)
                        && distance_sq(a.cell, e.cell) <= (p.ground_range.clamp(1, 64) + 2).pow(2)
                }))
        {
            continue;
        }
        targets.push((!siege, e.hp, e.id, e, p));
    }
    targets.sort_by_key(|t| (t.0, t.1, t.2));
    for (_, _, _, e, p) in targets {
        let mut ships: Vec<_> = fleet
            .iter()
            .copied()
            .filter(|s| {
                !orders.held(s.id)
                    && !s.docked
                    && distance_sq(s.cell, e.cell) <= if p.underwater { 64 * 64 } else { 32 * 32 }
                    && (!p.underwater || reachable_near(sim, MovementZone::Water, s.cell, e.cell, 1).is_some())
                    && profiles.get(s.type_id).is_some_and(|gun| {
                        let r = gun.ground_range.clamp(1, 32);
                        gun.rate_vs(p) > 0
                            && (distance_sq(s.cell, e.cell) <= r * r
                                || reachable_near(sim, MovementZone::Water, s.cell, e.cell, r)
                                    .is_some())
                    })
            })
            .collect();
        ships.sort_by_key(|s| (distance_sq(s.cell, e.cell), s.id));
        ships.truncate(3);
        if ships.is_empty() {
            continue;
        }
        orders.attack(state, &ships, e);
        fleet.retain(|s| !ships.iter().any(|u| u.id == s.id));
    }
}
