use flow_like::flow::execution::context::ExecutionContext;
use flow_like::flow::execution::images;
pub use flow_like::flow::execution::images::{
    ImageEntry as NodeImageWrapper, ImageGuard, ImageHandle,
};
use flow_like_types::Result;
use flow_like_types::image::DynamicImage;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// An image a pin carries: the id of a decoded image the run holds
/// (see [`images`](flow_like::flow::execution::images)).
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
pub struct NodeImage {
    pub image_ref: String,
}

impl NodeImage {
    pub async fn new(ctx: &mut ExecutionContext, image: DynamicImage) -> Self {
        NodeImage {
            image_ref: images::add_image(&ctx.cache, image).await,
        }
    }

    /// A new image with this one's pixels, shared until either changes. A node that puts
    /// new pixels in the copy with [`ImageGuard::replace`] copies nothing.
    pub async fn copy_image(&self, ctx: &mut ExecutionContext) -> Result<Self> {
        Ok(NodeImage {
            image_ref: images::copy_image(&ctx.cache, &self.image_ref).await?,
        })
    }

    /// The image, kept in memory until the handle is dropped.
    pub async fn get_image(&self, ctx: &mut ExecutionContext) -> Result<ImageHandle> {
        images::image_handle(&ctx.cache, &self.image_ref).await
    }
}
