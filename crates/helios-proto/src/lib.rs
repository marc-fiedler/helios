//! gRPC types and clients for the services Helios talks to.
//!
//! The `.proto` files are copies; the sources of truth live in the Gravity and Singularity
//! repositories (see `docs/INTEGRATIONS.md` §1 and `scripts/check-protos.sh`).

pub mod gravity {
    pub mod v1 {
        tonic::include_proto!("snakenet.gravity.v1");
    }
}

pub mod singularity {
    pub mod v1 {
        tonic::include_proto!("singularity.v1");
    }
}
