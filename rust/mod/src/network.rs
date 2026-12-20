// SPDX-License-Identifier: GPL-2.0-or-later
//! nifm: the network is there.

use crate::host::{self, Req, Resp};
use crate::{log, own_address};

pub fn root(req: &Req, resp: &mut Resp) {
    match req.cmd {
        4 | 5 => resp.object(host::service(c"nifm:IGeneralService", Box::new(general))),
        c => log!("nifm: cmd {c} (ok)"),
    }
}

fn general(req: &Req, resp: &mut Resp) {
    let ip = own_address().octets();
    match req.cmd {
        1 => {
            // GetClientId
            if let Some(b) = req.output(0).get_mut(..4) {
                b.copy_from_slice(&1u32.to_le_bytes());
            }
        }
        4 => resp.object(host::service(c"nifm:IRequest", Box::new(request))), // CreateRequest
        5 => req.output(0).fill(0), // GetCurrentNetworkProfile (no proxy)
        12 => resp.put(0, &ip),     // GetCurrentIpAddress
        15 => {
            // GetCurrentIpConfigInfo: automatic, address, mask, gateway; automatic, two DNS servers
            let router = [ip[0], ip[1], ip[2], 1];
            resp.put(0, &[0; 22]);
            resp.put(0, &[1]);
            resp.put(1, &ip);
            resp.put(5, &[255, 255, 255, 0]);
            resp.put(9, &router);
            resp.put(13, &[1]);
            resp.put(14, &router);
        }
        18 => resp.put(0, &[2, 3, 4]), // GetInternetConnectionStatus: cable, full strength, connected
        21 | 22 => resp.put(0, &[1]),  // IsAnyInternetRequestAccepted, IsAnyForegroundRequestAccepted
        c => log!("nifm: general cmd {c} (ok)"),
    }
}

fn request(req: &Req, resp: &mut Resp) {
    match req.cmd {
        0 => resp.u32(0, 3), // GetRequestState: accepted
        2 => {
            // GetSystemEventReadableHandles
            resp.happened();
            resp.happened();
        }
        _ => {} // GetResult, Submit, Cancel, its settings
    }
}
