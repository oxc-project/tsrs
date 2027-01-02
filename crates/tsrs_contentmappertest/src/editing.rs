use tsrs_contentmapper::{
    METHOD_INITIALIZE, METHOD_TRANSFORM, MappedOutput, ProtocolJson, SupplementalOutput,
    TransformParams, TransformResult,
};
use tsrs_core::json::Value;
use tsrs_ipc as ipc;
use tsrs_spanmap::{Feature, Kind, Segment};

use crate::protocol::{
    TestHandler, initialize_result, no_notifications, unexpected_method, unmarshal_params,
};

// editing.go:15
pub struct PrefixedSupplementalHandler;

impl TestHandler for PrefixedSupplementalHandler {}

// A verbatim segment with every feature, the shape most of editing.go's segments have.
fn verbatim_segment(
    virtual_start: usize,
    virtual_end: usize,
    original_start: usize,
    original_end: usize,
) -> Segment {
    Segment {
        virtual_start: virtual_start as u32,
        virtual_end: virtual_end as u32,
        original_start: original_start as u32,
        original_end: original_end as u32,
        kind: Kind::VERBATIM,
        features: Feature::All,
    }
}

impl ipc::Handler for PrefixedSupplementalHandler {
    // editing.go:17
    fn handle_request(&self, method: &str, params: Option<&Value>) -> Result<Value, ipc::Error> {
        match method {
            METHOD_INITIALIZE => Ok(initialize_result("mapper").marshal_json()),
            METHOD_TRANSFORM => {
                const PREFIX: &str = "/* generated */\n";

                let p: TransformParams = unmarshal_params(params)?;
                let content = p.content.as_str();
                let mut features = Feature::All;
                if p.file_name.contains("folding-disabled")
                    || p.file_name.contains("codelens-disabled")
                    || p.file_name.contains("formatting-disabled")
                {
                    features = Feature::None;
                }
                let mut supplemental_text = format!("{PREFIX}{content}");
                let mut segments = vec![Segment {
                    features,
                    ..verbatim_segment(PREFIX.len(), PREFIX.len() + content.len(), 0, content.len())
                }];
                if p.file_name.contains("formatting-split") {
                    const GENERATED: &str = "const generated={x:1};\n";

                    let Some(second_start) = content.find("function second") else {
                        return Err(ipc::Error::new(
                            "contentmappertest: formatting-split input is missing function second",
                        ));
                    };
                    supplemental_text = format!(
                        "{PREFIX}{}{GENERATED}{}",
                        &content[..second_start],
                        &content[second_start..]
                    );
                    segments = vec![
                        verbatim_segment(
                            PREFIX.len(),
                            PREFIX.len() + second_start,
                            0,
                            second_start,
                        ),
                        verbatim_segment(
                            PREFIX.len() + second_start + GENERATED.len(),
                            supplemental_text.len(),
                            second_start,
                            content.len(),
                        ),
                    ];
                }
                if p.file_name.contains("formatting-overlap") {
                    const WRAPPER_START: &str = "if (true) {\n";
                    const WRAPPER_END: &str = "}\n";

                    let (Some(second_start), Some(third_start)) =
                        (content.find("function second"), content.find("function third"))
                    else {
                        return Err(ipc::Error::new(
                            "contentmappertest: formatting-overlap input is missing function second or third",
                        ));
                    };
                    supplemental_text =
                        format!("{WRAPPER_START}{}{WRAPPER_END}", &content[second_start..]);
                    segments = vec![verbatim_segment(
                        WRAPPER_START.len(),
                        WRAPPER_START.len() + content.len() - second_start,
                        second_start,
                        content.len(),
                    )];
                    let canonical_mappings =
                        tsrs_spanmap::new(&[verbatim_segment(0, third_start, 0, third_start)])
                            .tuples();
                    let mappings = tsrs_spanmap::new(&segments).tuples();
                    return Ok(TransformResult {
                        mapped_output: MappedOutput {
                            text: content[..third_start].to_string(),
                            extension: ".ts".to_string(),
                            mappings: canonical_mappings,
                            ..Default::default()
                        },
                        supplemental: vec![SupplementalOutput {
                            mapped_output: MappedOutput {
                                text: supplemental_text,
                                extension: ".ts".to_string(),
                                mappings,
                                ..Default::default()
                            },
                        }],
                        ..Default::default()
                    }
                    .marshal_json());
                }
                let mappings = tsrs_spanmap::new(&segments).tuples();
                let mut canonical = MappedOutput {
                    text: "export {};".to_string(),
                    extension: ".ts".to_string(),
                    ..Default::default()
                };
                if p.file_name.contains("folding-duplicate")
                    || p.file_name.contains("codelens-disabled")
                    || p.file_name.contains("codelens-duplicate")
                {
                    let canonical_mappings =
                        tsrs_spanmap::new(&[verbatim_segment(0, content.len(), 0, content.len())])
                            .tuples();
                    canonical = MappedOutput {
                        text: content.to_string(),
                        extension: ".ts".to_string(),
                        mappings: canonical_mappings,
                        ..Default::default()
                    };
                }
                Ok(TransformResult {
                    mapped_output: canonical,
                    supplemental: vec![SupplementalOutput {
                        mapped_output: MappedOutput {
                            text: supplemental_text,
                            extension: ".ts".to_string(),
                            mappings,
                            ..Default::default()
                        },
                    }],
                    ..Default::default()
                }
                .marshal_json())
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

// editing.go:127
pub struct UnmappedFoldingHandler;

impl TestHandler for UnmappedFoldingHandler {}

impl ipc::Handler for UnmappedFoldingHandler {
    // editing.go:129
    fn handle_request(&self, method: &str, _params: Option<&Value>) -> Result<Value, ipc::Error> {
        match method {
            METHOD_INITIALIZE => Ok(initialize_result("mapper").marshal_json()),
            METHOD_TRANSFORM => {
                let mappings = tsrs_spanmap::new(&[]).tuples();
                Ok(TransformResult {
                    mapped_output: MappedOutput {
                        text: "import \"a\";\nimport \"b\";\n/*\n * generated\n */\nexport {};"
                            .to_string(),
                        extension: ".ts".to_string(),
                        mappings,
                        ..Default::default()
                    },
                    ..Default::default()
                }
                .marshal_json())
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
