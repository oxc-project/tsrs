use tsrs_contentmapper::{
    METHOD_INITIALIZE, METHOD_TRANSFORM, ProtocolJson, TransformParams, TransformResult,
};
use tsrs_core::json::Value;
use tsrs_ipc as ipc;

use crate::protocol::{
    TestHandler, identity_mapped_output, initialize_result, no_notifications, unexpected_method,
    unmarshal_params,
};

// verbatim.go:13
pub struct VerbatimHandler;

// verbatim.go:15
pub struct ModuleVerbatimHandler;

// verbatim.go:18
// formatVerbatimHandler maps content to a .cts file when it contains "cjs", and to a .mts file otherwise.
pub struct FormatVerbatimHandler;

impl TestHandler for VerbatimHandler {}

impl ipc::Handler for VerbatimHandler {
    // verbatim.go:20
    fn handle_request(&self, method: &str, params: Option<&Value>) -> Result<Value, ipc::Error> {
        match method {
            METHOD_INITIALIZE => Ok(initialize_result("mapper").marshal_json()),
            METHOD_TRANSFORM => {
                let p: TransformParams = unmarshal_params(params)?;
                let mapped_output = identity_mapped_output(&p.content)?;
                Ok(TransformResult { mapped_output, ..Default::default() }.marshal_json())
            }
            _ => Err(unexpected_method(method)),
        }
    }

    fn handle_notification(
        &self,
        _method: &str,
        _params: Option<&Value>,
    ) -> Result<(), ipc::Error> {
        no_notifications()
    }
}

impl TestHandler for ModuleVerbatimHandler {}

impl ipc::Handler for ModuleVerbatimHandler {
    // verbatim.go:39
    fn handle_request(&self, method: &str, params: Option<&Value>) -> Result<Value, ipc::Error> {
        match method {
            METHOD_INITIALIZE => Ok(initialize_result("mapper").marshal_json()),
            METHOD_TRANSFORM => {
                let p: TransformParams = unmarshal_params(params)?;
                let mut mapped_output = identity_mapped_output(&p.content)?;
                mapped_output.extension = ".mts".to_string();
                Ok(TransformResult { mapped_output, ..Default::default() }.marshal_json())
            }
            _ => Err(unexpected_method(method)),
        }
    }

    fn handle_notification(
        &self,
        _method: &str,
        _params: Option<&Value>,
    ) -> Result<(), ipc::Error> {
        no_notifications()
    }
}

impl TestHandler for FormatVerbatimHandler {}

impl ipc::Handler for FormatVerbatimHandler {
    // verbatim.go:59
    fn handle_request(&self, method: &str, params: Option<&Value>) -> Result<Value, ipc::Error> {
        match method {
            METHOD_INITIALIZE => Ok(initialize_result("mapper").marshal_json()),
            METHOD_TRANSFORM => {
                let p: TransformParams = unmarshal_params(params)?;
                let mut mapped_output = identity_mapped_output(&p.content)?;
                mapped_output.extension =
                    if p.content.contains("cjs") { ".cts" } else { ".mts" }.to_string();
                Ok(TransformResult { mapped_output, ..Default::default() }.marshal_json())
            }
            _ => Err(unexpected_method(method)),
        }
    }

    fn handle_notification(
        &self,
        _method: &str,
        _params: Option<&Value>,
    ) -> Result<(), ipc::Error> {
        no_notifications()
    }
}
