//! Briefly close up a stretched column before the next step enters fire.
use super::*;

pub(super) fn regroup(
    sim: &Simulation,
    view: &View,
    profiles: &Profiles,
    state: &mut ArmyState,
    orders: &mut Orders<'_>,
    group: &[&Own],
    center: (u16, u16),
) -> bool {
    if group.len() < 12
        || view.frame.saturating_sub(state.step_frame) >= 180
        || group
            .iter()
            .filter(|u| distance_sq(u.cell, center) <= 36)
            .count()
            * 4
            >= group.len() * 3
    {
        return false;
    }
    let ground = group.iter().any(|u| !u.airborne);
    let air = group.iter().any(|u| u.airborne);
    // A strategic report may be well behind the front of its group.
    let radius = group.iter().map(|unit| isqrt(distance_sq(center, unit.cell)))
        .chain([isqrt(distance_sq(center, state.step)), 6]).max().unwrap_or(6);
    let guns: Vec<_> = view
        .contacts()
        .filter_map(|e| {
            let hull = profiles.get(e.type_id)?;
            let p = e
                .cargo
                .first()
                .filter(|_| hull.gunner)
                .and_then(|&g| profiles.part(Part::Gunner(e.type_id, g)))
                .unwrap_or(hull);
            let weapon_reach = |p: &Profile| {
                (if ground { p.ground_range } else { 0 }).max(if air { p.air_range } else { 0 })
            };
            let mut range = weapon_reach(p);
            if hull.occupy_fire || hull.open_topped {
                for &rider in &e.cargo {
                    if let Some(gun) = profiles.part(Part::Rider(e.type_id, rider)) {
                        range = range.max(weapon_reach(gun));
                    }
                }
            }
            let reach = range.saturating_add(radius).saturating_add(3);
            (range > 0 && distance_sq(center, e.cell) <= reach.saturating_mul(reach))
                .then_some((e.cell, range))
        })
        .collect();
    let safe = |at, margin: i32| {
        guns.iter()
            .all(|&(cell, r)| {
                let reach = r.saturating_add(margin);
                distance_sq(at, cell) > reach.saturating_mul(reach)
            })
    };
    if safe(state.step, 1) || !safe(center, 1) || group.iter().any(|u| !safe(u.cell, 0)) {
        return false;
    }
    let mut assigned = 0;
    for (index, &u) in group.iter().enumerate() {
        if orders.held(u.id) || u.docked || u.deployed || u.deploy_transitioning {
            continue;
        }
        let offset = (index % 7) as i32 - 3;
        let line = sideways(center, center, state.step, offset);
        let goal = match reach_of(sim, profiles, u) {
            Some(reach) => reach_cell(sim, reach, line, 2),
            None if u.airborne => Some(line),
            _ => None,
        };
        let Some(goal) =
            goal.filter(|&cell| safe(cell, 1) && !orders.blocks_ground_cell(cell, false))
        else {
            continue;
        };
        if distance_sq(u.cell, goal) > 4 {
            orders.move_to(state, &[u], goal);
        } else if state
            .orders
            .get(&u.id)
            .is_some_and(|o| matches!(o.kind, ATTACK_MOVE | MOVE | ATTACK))
        {
            orders.push([Command::Stop { entity_id: u.id }]);
            state.orders.remove(&u.id);
        }
        assigned += 1;
    }
    assigned > 0
}

// Keep moving and firing, but stagger the approach to splash AA.
pub(super) fn spread(
    view: &View,
    profiles: &Profiles,
    state: &mut ArmyState,
    orders: &mut Orders<'_>,
    marching: &mut Vec<&Own>,
    from: (u16, u16),
    to: (u16, u16),
) {
    if from == to || marching.iter().filter(|u| u.airborne).take(3).count() < 3 {
        return;
    }
    let radius = view
        .contacts()
        .filter_map(|e| {
            let p = profiles.get(e.type_id)?;
            (p.air_splash > 0
                && p.hits_air()
                && distance_to_way_sq(e.cell, from, to) <= (p.air_range.clamp(1, 64) + 8).pow(2))
            .then_some(p.air_splash)
        })
        .max()
        .unwrap_or(0);
    if radius == 0 {
        return;
    }
    let spacing = (radius * 2 + 1).min(4);
    let mut index = 0;
    let mut used = BTreeSet::new();
    marching.retain(|&u| {
        if !u.airborne || orders.held(u.id) || u.docked {
            return true;
        }
        let (x, y) = air_slot(from, to, index, spacing);
        index += 1;
        if x >= view.map_size.0 || y >= view.map_size.1 || !used.insert((x, y)) {
            return true;
        }
        if view.contacts().any(|e| {
            profiles.get(e.type_id).is_some_and(|gun| {
                let range = gun.air_range.clamp(0, 64);
                range > 0
                    && distance_to_way_sq(e.cell, u.cell, to) > range * range
                    && distance_to_way_sq(e.cell, u.cell, (x, y)) <= range * range
            })
        }) {
            return true;
        }
        orders.attack_move(state, &[u], (x, y));
        false
    });
}

fn air_slot(from: (u16, u16), to: (u16, u16), index: usize, spacing: i32) -> (u16, u16) {
    let x = i32::from(to.0) - i32::from(from.0);
    let y = i32::from(to.1) - i32::from(from.1);
    let dx = if 2 * x.abs() < y.abs() { 0 } else { x.signum() };
    let dy = if 2 * y.abs() < x.abs() { 0 } else { y.signum() };
    let side = [0, -1, 1, -2, 2, -3, 3, -4, 4][index % 9] * spacing;
    let depth = ((index / 9) % 3) as i32 * spacing.min(3);
    let coord = |v: i32| v.clamp(0, u16::MAX as i32) as u16;
    (
        coord(i32::from(to.0) - side * dy - depth * dx),
        coord(i32::from(to.1) + side * dx - depth * dy),
    )
}

#[cfg(all(test, tests_sim_commander))]
#[test]
fn flak_approach_separates_adjacent_air_units() {
    for destination in [(40, 20), (40, 40)] {
        let slots: Vec<_> = (0..15)
            .map(|i| air_slot((20, 20), destination, i, 3))
            .collect();
        for (i, &p) in slots.iter().enumerate() {
            assert!(slots[..i].iter().all(|&q| distance_sq(p, q) >= 9));
        }
    }
}
