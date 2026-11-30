//! The request's `trip`: one route per path found (the best, then each alternate),
//! with a leg per pair of break locations (the assembly in mainline's `path_depart_at`
//! and `path_arrive_by`).

use std::sync::Arc;

use jiff::Timestamp;
use valhalla_graphtile::tile_provider::GraphTileProvider;
use valhalla_proto::{Api, Options, Trip, TripRoute};
use valhalla_response::ValhallaError;

use super::leg::{LegContext, build_leg};
use crate::error::ThorError;
use crate::path::Paths;
use crate::route::Thor;
use valinor_sif::SpeedProfile;
use valinor_tyr::AttributesController;

impl<P: GraphTileProvider> Thor<P> {
    /// Builds the request's `trip` from the paths [`Thor::route`] found
    /// (mainline's `TripLegBuilder::Build` for each leg, and the trip's routes and legs).
    ///
    /// `api` must be the request as [`Thor::route`] left it
    /// (its options carry the locations path search updated).
    ///
    /// # Errors
    ///
    /// Error 499 for failures mainline reports as exceptions: tiles that are gone,
    /// corrupt tile data, or locations whose candidate edges don't match the path
    /// (mainline's "`leg_shape_index` not set for intermediate location" among them).
    pub fn build_trip(&self, api: &mut Api, paths: &Paths) -> Result<(), ValhallaError> {
        self.build_trip_interruptible(api, paths, Timestamp::now(), &|| false)
    }

    /// [`Thor::build_trip`], with `now` as the current time,
    /// giving up when `interrupt` returns true (it is checked before each leg, as in mainline).
    ///
    /// # Errors
    ///
    /// As for [`Thor::build_trip`]; an interrupt is error 499
    /// (see [`Thor::route_interruptible`]).
    pub fn build_trip_interruptible(
        &self,
        api: &mut Api,
        paths: &Paths,
        now: Timestamp,
        interrupt: &dyn Fn() -> bool,
    ) -> Result<(), ValhallaError> {
        let options = api
            .options
            .as_ref()
            .ok_or(ThorError::Options("the request has no options".to_owned()))?;
        // Routes (and `trace_route`) use a non-strict filter.
        let controller = AttributesController::new(options, false);
        // The speed profile the paths were found with, so that the request sees one profile
        // however the server's changes; or, for paths from elsewhere, the profile now.
        let speed_profile = paths.speed_profile_or(|| self.config().speed_profile.load());
        let trip = self.trip(
            options,
            paths,
            speed_profile.as_ref(),
            &controller,
            now,
            interrupt,
        )?;
        api.trip = Some(trip);
        Ok(())
    }

    /// The trip of `paths`, costed with the request's speed profile snapshot, with the
    /// attributes `controller` allows (map matching passes `trace_attributes`'s strict one).
    pub(crate) fn trip(
        &self,
        options: &Options,
        paths: &Paths,
        speed_profile: Option<&Arc<SpeedProfile>>,
        controller: &AttributesController,
        now: Timestamp,
        interrupt: &dyn Fn() -> bool,
    ) -> Result<Trip, ThorError> {
        let proto = options
            .costings
            .get(&options.costing_type)
            .cloned()
            .unwrap_or(valhalla_proto::Costing {
                r#type: options.costing_type,
                ..valhalla_proto::Costing::default()
            });
        // Trip building only asks the costing for edge speeds and travel types,
        // which path search's adjustments (passes and hierarchy limits) don't change.
        let costing = self.costing(&proto, speed_profile)?;
        let ctx = LegContext {
            speed_profile,
            control_scales: self.config().control_scales.as_ref(),
            provider: self.provider(),
            options,
            controller,
            costing: &costing,
            now,
        };
        let mut trip = Trip::default();
        for route in &paths.routes {
            let mut legs = Vec::with_capacity(route.legs.len());
            for leg in &route.legs {
                if interrupt() {
                    return Err(ThorError::Interrupted);
                }
                legs.push(build_leg(&ctx, leg)?);
            }
            trip.routes.push(TripRoute {
                legs,
                ..TripRoute::default()
            });
        }
        Ok(trip)
    }
}
